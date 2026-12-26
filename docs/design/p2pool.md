# Design: a mining pool with no operator (P2Pool style)

Status: **design proposal; Stage 1 (the core library), Stage 2 (the share network) and the first part of Stage 3
(`ltr-miner --p2pool`, on the test network and regtest only) built.** Nothing in this document is a rule
of Lataris until the owner approves an activation height; for this design that is the start (genesis) of the main
share chain. It proposes **no consensus change** (§12). Stage 0 of the build plan, a simulation of the share
chain, is done: its results and the changes they led to are in §18. A second pass over Stage 0 corrected the model
and some of its figures, measured stronger attacks, and wrote the exact rules (integer arithmetic, encodings,
limits) that Stage 1 builds from; what it changed is listed in §18.9, and what Stage 1 must prove in §18.10.
Stage 1, `crates/ltr-p2pool` with an independent Python reference, proves every point of §18.10; what it proved
and the rules building it made exact are in §18.11. Every statement is marked by what it rests on:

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
3. Every share's coinbase pays the **PPLNS split** of the last 4,320 shares before it (about 12 hours) and the
   share's own work, as computed from the share chain, which every node can recompute. A share whose coinbase pays
   anything else is invalid.
4. A share that also meets the **main target** is a valid Lataris block. Every share-chain node that sees it
   sends it to the Lataris network, so the block pays everyone in the window directly, at once, as immature
   coinbase outputs.
5. Small amounts are not paid as dust: below a threshold, payouts go through a lottery whose expected value is
   the exact PPLNS amount (§6.4).

Nobody holds coins, nobody can change the split, and there is no fee. The Lataris network sees ordinary blocks
with a coinbase of up to 65 outputs.

## 4. What carries over from earlier P2Pools

**Monero's P2Pool** (as we understand its current design: 10-second shares, a PPLNS window of 2,160 shares,
uncles up to 3 deep with a 20 % penalty, every node submitting found blocks, a separate "mini" chain for small
miners, RandomX verification of each share, payouts in the coinbase, no fee).

| Part | Carries over? | Why |
|---|---|---|
| Share chain of main-format headers, commitment in the coinbase | Yes | Monero uses the coinbase's extra field; Lataris has the coinbase witness item (100 bytes, in the wtxid, committed by `witness_root`) |
| 10-second shares | Yes | Same RandomX verification cost; 6 shares per Lataris block instead of 12 per Monero block |
| Uncles with a penalty | Yes | Keeps latency from costing slow connections their shares |
| Every node submits a found block | Yes, strengthened | Here a main-target share is accepted only with its full block (§7.3), so no miner is credited for a share whose block it keeps; discarding such shares remains possible, as in every pool (§18.5) |
| PPLNS by share count | Yes, longer | 4,320 shares (12 h) instead of 2,160: still shorter than the 16.7 h maturity, and twice the presence in the window for small miners |
| One output per miner, no threshold | **No** | Spending an output costs about 1,357 vB here (ML-DSA), far more than on Monero; outputs are capped at 65 and small amounts go through a lottery (§6.4) |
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

All integers little-endian; `Vec` and `Bytes` carry a CompactSize count; encodings as SPEC §2. Decoding consumes
the input exactly ([SER-5]); any field outside the ranges below is a decode error.

```
ShareData =
    version: u8                  1
  ‖ parent: Hash256              the parent share's id; for the first share, the chain id
  ‖ height: u64                  the parent's height + 1 (the genesis has height 0, the first share 1)
  ‖ uncles: Vec<Hash256>         0 to 4 share ids, in strictly ascending byte order (§5.4)
  ‖ payout: OutputLock           version 0x01, 0x02 or 0x05, program of exactly 32 bytes (34 bytes encoded)
  ‖ coinbase_value: u64          what the coinbase pays in total, in units: at least 1
  ‖ share_bits: u32              the share target, compact form ([POW-1]), as §5.3 computes it
  ‖ behind: i32                  seconds the chain is behind the schedule of §5.3, negative when ahead; the first's is T
  ‖ latest_time: u64             the latest header time of all shares before; for the first, its own header's

Share (wire) =
    header: 120 bytes            a Lataris header (SPEC §6)
  ‖ data: ShareData              100 + 32 × (number of uncles) bytes: at most 228
  ‖ cb_witness: Bytes            the coinbase's witness item, 37 to 100 bytes (§5.2)
  ‖ txid_branch: Vec<Hash256>    the coinbase txid's merkle path to merkle_root, leaf end first
  ‖ wtxid_branch: Vec<Hash256>   the coinbase wtxid's merkle path to witness_root, leaf end first
```

- **`behind` and `latest_time`** *(Stage 2, §18.12, §18.14)* are what a share's target and its child's `behind` are computed
  from (§5.3); `behind` is a signed number, two's complement. They follow from the parent alone. Every share carries them, so that a node can check the targets of a chain
  whose beginning nobody keeps any more (§5.5); a share with other values is invalid. For the oldest share of such a chain
  they are bounded and not known: §8.6 says what is checked of it and what is taken on trust. Neither is a cumulative-work
  field: a share cannot prove work that is no longer there, so none claims any.

- **The block a share describes** has `n` ≤ 4,096 transactions, the coinbase first (a template with more is
  trimmed, §6.3). Both branches have the same length, `ceil(log2 n)` hashes (0 for a coinbase alone, at most 12):
  under [HASH-4], where an odd last element is carried up unchanged, the first leaf has a sibling at every level.
  A root is the fold `h ← TaggedHash("LTR/merkle", h ‖ sibling)` from the leaf. Decoding checks that the branches are
  equally long and at most 12. The share does not say `n`, so nothing checks their length against it; the block does,
  when the share is one (§7.3).
- **Share id** = the header's block id, `SHA256d(header)` ([HASH-3]). When the share is a block, both ids agree.
- **Chain id** = `TaggedHash("LTR/p2pchain", network genesis block id ‖ the parameter encoding of §17)`. Two share
  chains (main and a later "mini") never accept each other's shares.
- **Size:** at most 1,219 bytes. A longer share message is refused before it is decoded.
- **There is no second form.** Until Stage 2 a share could also carry the ids of its block's other transactions, up to
  132,251 bytes. They cannot be checked before the block is there, and then say nothing new; dropped before any public
  share chain existed (§18.12).

### 5.2 The commitment in the coinbase (proposed)

The coinbase witness item is `"LTRP" ‖ 0x01 ‖ c ‖ extranonce`: the four ASCII bytes `4C 54 52 50`, the byte
`01`, `c = TaggedHash("LTR/p2pshare", chain id ‖ ShareData)` over ShareData's encoding (32 bytes), and 0 to 63
bytes of extranonce (8 used by `ltr-miner`): 37 to 100 bytes, as [TX-6] allows. The witness changes only the
wtxid, so the commitment reaches the header through `witness_root` ([BLK-3]); the payouts reach it through the
txid and `merkle_root`. Hashing the header therefore proves work on exactly this share data and exactly this
payout list. This is the same layout as the operator pool's `tag ‖ salt ‖ extranonce1 ‖ extranonce2`
(`docs/POOL.md` §4), so `ltr-miner`'s header building is reused.

A verifier rebuilds the whole coinbase (§6.2) from the share chain, the ShareData, the main parent's height and
`cb_witness`, and accepts the share only if `cb_witness` begins with `"LTRP" ‖ 0x01 ‖ c` for this ShareData, the
coinbase's txid folded with `txid_branch` gives `header.merkle_root`, and its wtxid folded with `wtxid_branch`
gives `header.witness_root`.

### 5.3 Share target and interval (proposed)

- **Interval: 10 s.** Verification costs one light-mode hash per share (15 ms on a desktop, tens of ms on a
  phone): at one share per 10 s, plus uncles, that is about 0.2 % of one desktop core. A shorter interval doubles
  both the verification load and the uncle rate, which depends on propagation time over the interval; a longer
  one makes the window cover more hours for the same number of shares. A small miner's expected number of shares
  in the window is `4,320 × h / R` (own rate `h`, pool rate `R`) whatever the interval, so the interval does not
  change fairness, only load and the window's length in time.
- **Difficulty: ASERT**, [DIFF-1]'s algorithm and code with `R = 0`, on the share chain: target spacing
  `T` = 10 s, half-life `L` = 1,800 s. The share at height 1 has `share_bits = genesis_bits` (§17). For a share at height
  `h ≥ 2`, `anchor_target = target(genesis_bits)`, `time_delta = behind` as the share itself carries it, `height_delta = 0`, and
  `exponent`, `factor` and `t` are computed exactly as in [DIFF-1];
  `next_target` is 1 if `t = 0`, the floor target if `t` exceeds it, else `t`; `asert_bits =
  compact(next_target)`. It reuses tested code and vectors; a doubling of the pool's hash rate is absorbed in
  about 30 minutes. Uncles do not enter it, nor does the height.
- **How far behind its schedule a chain is** *(Stage 2, §18.14)*. The first share carries `behind = T`, since it is itself the
  one that is due, and its own header's time as `latest_time`. For a share at height `h ≥ 2` with parent `P`:

  ```
  latest_time = max(P.latest_time, P.header.time)
  behind      = min(D, max(−A, P.behind + min(latest_time − P.latest_time, G) − (0 if P is at the ceiling, else T)))
  ```

  `P` is at the ceiling when `target(P.asert_bits) < target(P.header.bits)`, `asert_bits` as computed for `P` itself. So the
  child of a first share that counts is on time, at 0. The schedule's clock never goes back, and of a longer step than
  `G` = 1,800 s the rest is skipped. One gap, however long,
  makes the targets at most twice as light as before (each further one of half an hour or more does so again, §18.14),
  and the pool goes on where it stopped, instead of making up for hours without shares by thousands of light ones that
  push the work from before the pause out of the window unpaid. The clock has to be the latest time and not the
  parent's: a share may say a time from before the pause as long as the median allows it, and with skipped hours held
  against that time its child would need millions of times the work.
- **One number and not two times** *(Stage 2, §18.14)*. Before, a share carried the time at which its schedule started, and how
  far behind it was followed from that, the latest time and its height. A time cannot be before 0: a made-up chain with a height
  just below what `A` allows for its time was taken, and a few quick shares later no share could follow its best one. Now
  nothing the schedule needs has an end that a chain can run into.
- **How far behind** *(Stage 2, §18.14)*. `D` is the least whole number of seconds behind the schedule at which [DIFF-1]'s
  formula, with `R = 0`, makes a target from `genesis_bits` that is the floor's or easier: 0 where `genesis_bits` is the
  floor, as on the testnet, and 13,057 s on main with `R0` = 1 MH/s. Beyond `D` seconds the target stays where it
  is, at the floor, and the schedule only owes shares: a pool with 2,000 H/s, a third of what a share at the floor in 10 s
  takes, would be two weeks behind after three, and once it has 100 kH/s make 130,000 shares at the floor in a day, a
  window in 47 minutes. So what is beyond `D` is skipped. It changes nothing for a pool whose
  shares are heavier than the floor.
- **How far ahead** *(Stage 2, §18.14)*. `A` = 86,400 s, a day. A chain that is ahead by that much asks for `2^48` times the
  work of its first share, and no pool gets there by mining. The limit is for the oldest share of a chain whose beginning
  is gone (§8.6): nobody can check what its schedule follows from, and one made up without a limit would let every share of
  the chain have to be a main block for as long as its maker likes, in every node that took it. With the limit that is over
  after a day.
- **The limits cannot contradict each other.** `D` and `A` are not negative, so `−A ≤ 0 ≤ D`, and `behind` is the same in whatever
  order the two are applied (every pair: §18.14). The first share is outside them where `D < T`, as on the testnet, where
  `D = 0`: they are asked of from height 2 on, and its child is within them.
- **Ceiling:** `share_bits = asert_bits`, except that when `target(asert_bits) < target(header.bits)` (harder than
  the main target of the same header), `share_bits = header.bits`. So every block is also a share. The ceiling
  applies at every height, the first share's included (its `asert_bits` is `genesis_bits`): otherwise a first share
  whose `genesis_bits` is harder than main's target could be a block without being a share. *(Stage 1, §18.11.)* It is
  applied after the floor, so where main's target is easier than the floor (possible on the testnet, whose `pow_limit` is
  `0x1f3fffff`), a share is exactly as hard as a block.
- **A share at the ceiling does not move the schedule on** *(Stage 2, §18.14)*. It is easier than the schedule asks for, so it
  does not count as one of the shares that were due: its child is no less far behind for it, and only the time that
  passes makes a difference. Without this, whoever finds an easy main parent pushes the schedule of all the others. A
  main block may say a time two hours ahead; on the testnet its child's target is then 16 times easier, and a party with
  as much rate as the network, that mines its shares on such parents for 12 hours, left the pool with a schedule 43 hours
  ahead, in which every share had to be a main block for 63 more. The same holds after a jump of the pool's rate, while
  main's target is still behind it. The comparison is with the target the schedule alone gives, not with `share_bits`: a
  share for which both are the same counts.
- **Floor:** `target(0x1f00ffff)`, main's `pow_limit`, `2^240 − 2^224`: a share needs at least 65,537 hashes of
  work, so a pool idle for a long time does not restart at a share rate that floods its nodes. At the floor a
  phone at 30 H/s finds a share in about 36 minutes on average.
- **Weight of a share** = its work, `floor(2^256 / (target(share_bits) + 1))` ([CHAIN-1]'s formula).
- **First target (proposed; §18.9, item 8).** `genesis_bits` is part of the parameter encoding (§17), so it is
  fixed with the chain id: `compact(floor(2^256 / (10 × R0)) − 1)` for the hash rate `R0` (hashes a second)
  expected to mine the chain when it starts, or the floor when `R0` is below 6,554 H/s. The testnet share chain
  starts at the floor, `0x1f00ffff`; for main, `R0` is set when the owner approves the main genesis
  (**unknown** until then). Reason: §18.6 measures what a wrong guess costs, and both directions are safe: ten
  times too easy gives about 0.7 shares a second and settles in about 67 minutes, ten times too hard gives
  shares about 100 s apart and settles in about 2.6 hours.

### 5.4 Uncles (proposed)

A share `S` at height `h` with parent `P` names 0 to 4 uncles, in strictly ascending byte order of their ids (so
none twice). Each uncle `U` must be:

1. a valid share the verifier has (one it lacks is fetched, and `S` waits as an orphan, §7.1);
2. of height `h − 3 ≤ U.height ≤ h − 1`;
3. the child of an ancestor of `S`: `U.parent` is the ancestor of `S` at height `U.height − 1`;
4. not itself an ancestor of `S`;
5. not named as an uncle by `S`'s ancestors at heights `h − 1` or `h − 2` (no other ancestor can have named it).

(An earlier wording, "whose parent is an ancestor at most 3 generations back", allowed only 2 heights below the
new share; the simulation of §18 uses 3 heights, as Monero's P2Pool does.) An uncle of weight `w` counts in the
window for its own payout lock as `w − floor(w / 5)` (80 %); the other `floor(w / 5)` (20 %) counts for `S`'s
payout lock, and both count at `S`'s position in the window. This keeps an orphaned share's work paid, gives
every share a reason to name uncles, and leaves a small cost to being late. A miner with more than 4 eligible
uncles names the 4 oldest (lowest height, then lowest id); that choice is not checked.

### 5.5 Fork choice (proposed)

The cumulative work of the genesis is 0; that of a share is its parent's, plus its own weight, plus the full
weight of every uncle it names (not reduced by the penalty). The best share is the valid share with the most
cumulative work; among equals, the one received first. Miners mine on the best share.

**Two chains without a common share in store.** Cumulative work can be compared only above a share both chains have,
and nobody keeps more than three windows (§10). A node that joins, or whose chain parts from a peer's further down,
compares what each chain is *worth now*:

- `N` is the number of main blocks in which a window of shares comes: the window times the interval, divided by main's
  spacing, 720 on main and 1,440 on the testnet. `T` is the height of the node's main tip.
- `S(n)` is the work of the chain's shares, and of the uncles they name, whose main parent is one of the last `n` blocks
  of the node's **active** main chain, each share once at its full weight. Only shares of the last two windows that the
  node has checked in full (§8.6) are in it. No header can be hashed before the main block it names exists, so nobody
  can make work for a time that is over, or for a main chain that is not the node's.
- A chain is worth `v = max(2 × S(N), S(2N))`: its work a main block over one window or over two, whichever is more.
- **Its own chain is also worth what the node saw of it.** For each stretch of `N` main blocks that ended `N` or more
  ago, with work `W` and first height `a`: `W × 2N / (T + 1 − a)`, its work divided by the windows since it began. The
  node keeps these as sums over `N / 12` main blocks for 100 windows, 1,200 numbers in 77 KB, however long a pause of the
  pool lasts, and stores them beside its shares.
- The node goes over to the other chain only if that chain's `v` is **more** than its own chain's worth. Among equals it
  stays; a node whose own chain is still empty takes any. When it goes over, it forgets the sums of the old chain.
- A node that finds the main tip more than `2N` above the last height it followed **was away**: it forgets its sums and
  compares like one that joins. That height is its own record; nothing a peer says enters into it. If the pool's chain
  still reaches its best share, there is nothing to compare: the pool's chain is the longer one of the same chain.
- While its main tip is more than an hour old, a node decides nothing.

A node's `v` rises with every change, so no set of chains can lead it round in a circle. Which starts of the comparison
were tried, and what each costs an attacker, is in §18.13; what remains is in §15.

### 5.6 Time rules (proposed)

The header time is the share's time and, if the share is a block, the block's time, so it must satisfy both
chains:

- main: `time > MTP(main parent)` ([BLK-7]) and `time ≤` adjusted clock + 7,200 s ([BLK-8]);
- share chain, for `h ≥ 2`: `time >` the median of the times of `P` and its up to 10 ancestors of height 1 or more
  (sorted; of `n` values the median is element `n / 2`, as [BLK-7]); the first share has no lower bound here;
- share chain: `time ≤` the node's adjusted clock + **60 s**, checked when the share arrives. Failing it is
  temporary, as [BLK-8]: the share is held and tried again, not marked invalid.

The 60-second limit is much stricter than main's 7,200 s, so a share-chain node never helps build the run of
far-future timestamps the swap draft describes.

### 5.7 The main parent (proposed)

`header.prev_hash` names the share's **main parent**, a main block header; `mh(S)`, the main parent's height + 1,
is the height the share has as a block. The share is valid only if:

1. the main parent is a header the verifier has, on any branch of its main header tree, with valid proof of
   work (one it lacks is fetched from its Lataris node or, if that does not have it, from the peer that sent the
   share, and the share waits, §7.1);
2. `header.bits` is the value [DIFF-1] gives the main parent's child ([BLK-6]), and the proof of work is checked
   under the key [POW-2] gives that child;
3. for `h ≥ 2`, `mh(S) ≥ mh(P) − 10`, so a chain of shares cannot walk its main parents back;
4. it is the main block that the parameters name as the share chain's start, or descends from it. *(Stage 2.)* The
   parameters may name none (§17), and then this rule asks nothing;
5. `coinbase_value` is at least the subsidy of a block at height `mh(S)` ([SUBSIDY-1]). *(Stage 3.)*

Rule 4 makes a start that nobody can mine ahead. The chain id is known to whoever has the program, so without it a chain
could be mined for as long as its miner likes before the pool's announced start, and its first hours would belong to
that miner. With it no share can be older than the block it names. The rule is on every share and not only on the first,
since the first shares are gone after a day and a half (§10): a chain that began too early would then look like any
other to whoever joins. A share waits while the named block is not on the verifier's main chain, so the block has to be
deep enough that it stays there, 100 blocks at least. What can still be mined ahead is the time between that block and
the day the programs that name it are given out.

Rule 5 keeps the pool's blocks whole. A block may claim less than it is allowed ([BLK-11]), and what it leaves is
nobody's for good: a share like that, once it is a block, would cost every miner in the window its pay, and its finder no
more than its own part. The subsidy follows from the network and the height, and the height from the header, which names
all that comes before it, so no two nodes can judge the same share differently. Fees are another matter: how much a block
collects shows only with its transactions, which its finder chooses (§6.6). While main's launch pays no subsidy the rule
asks nothing beyond the 1 unit of §5.1.

These checks depend only on the share chain and the main header tree, so every node that has both reaches the same
verdict, during sync as at the tip. In addition, as a **policy** applied only to a share as it arrives, a node
relays a share and mines on it only if its main parent's height is at least the node's best main header height minus
10; a share that fails only this is kept, not marked invalid, and counts as any other once others build on it. Until
then it stands back in the choice of §5.5: its parent is the candidate, not the share. The policy is applied once,
when the share arrives, and the answer is kept with the share. Applied anew at every main block, it would take the
best share away from every miner after ten main blocks without a share, and from some of them whenever a share names
a main parent just ten back. A share on a main parent that is no longer the tip is still a valid share: the work was
done. After a new main block, miners switch parents at once (as the operator pool's `clean` jobs do). A miner that
keeps mining on an older main parent makes blocks the main chain will not take, which has the effect of discarding
them (§18.5); the share chain shows it.

The best share's main parent can be higher than the node's best main block, on a side branch with more blocks and less
work. While it is more than 10 higher, no share on the active chain's tip can follow the best share by rule 3: no job is made
(`ShareChain::build`), and the miner says that it waits for the main chain to come within 10 blocks.

## 6. Payouts in the coinbase

### 6.1 The window (proposed)

The window of a share at height `h` is the shares of its chain at heights `max(1, h − 4,319)` to `h`: the share
itself and its 4,319 nearest ancestors (4,320 main-line shares, about 12 h, about 720 main blocks), each with the
uncles it names, credited as in §5.4. An uncle counts in every window that contains the share naming it, even
when the uncle's own height is below the window. The window of the genesis is empty. A window by count bounds
what a node must store and verify; a window by work (as `ltr-pool`'s `window_factor`) was considered and rejected
for that reason. A share's coinbase pays its parent's window and the share's own work (§6.2): everything it pays
is known before hashing, since the share's target is.

### 6.2 The split (proposed)

Inputs: the parent `P`, the new share's payout lock `λ_s` and weight `w_s` (§5.3), `V` = `coinbase_value`, and
`K_eff` (below). Every input of the direct set and the lottery comes from the **parent's window** (changed after
the simulation, §18.4), which the new share's miner cannot change; `λ_s`, `w_s` and `V` move no lottery point.
All arithmetic is on exact non-negative integers (products stay below 2^335 and sums below 2^271, so 384 bits
suffice: a weight is at most 2^255, a window credits at most 5 × 4,320 of them, and the largest product is `V`,
below 2^64, times such a sum); `floor` is integer division. A lock is compared by its 34-byte encoding
(`version ‖ 0x20 ‖ program`), as bytes.

0. If `P` is the genesis, the coinbase has one output, `V` to `λ_s`, and the split ends.
1. For every payout lock `λ` credited in `P`'s window, `w_λ` is the sum of its credits; `W_par = Σ w_λ` and
   `W = W_par + w_s`.
2. **Finder:** `amt[λ_s] = floor(V × w_s / W)`.
3. **Direct set:** every lock with `w_λ × K_eff ≥ W_par`. Each adds `floor(V × w_λ / W)` to `amt[λ]` (to the
   finder's amount if `λ = λ_s`).
4. **Pot:** every other lock of the parent's window (`λ_s` included if it is there below the threshold), total
   weight `W_p`. The pot's amount is `P_pot = V − Σ amt`, which includes every flooring remainder and is never
   negative.
5. If the pot is empty or `P_pot < 50,000` units, `amt[λ_s] += P_pot` and the split ends. Otherwise the lottery
   of §6.4 adds `P_pot` to the pot's locks.
6. Every lock with `amt > 0` gets exactly one output of that amount. Outputs are ordered by amount, largest first,
   then by lock encoding, ascending. Their sum is exactly `V`, and since `V ≥ 1` there is at least one ([TX-3]).

The uncles a share names therefore count from its children's windows on, not in its own coinbase.

**`K_eff` (proposed, after the second pass in §18.2).** `K` = **64** (changed from 128 after the simulation), lowered
when the pool finds a large share of main's blocks. In `P`'s window let `B` be the number of main-line shares
(uncles not counted) whose proof-of-work hash met their own header's main target, `target(header.bits)`, and
`M = max(1, mh(P) − mh(O) + 1)`, where `O` is the window's oldest main-line share (`mh` as in §5.7). Then
`K_eff = K` when `4 × B ≤ M`; `K / 2` (32) when `4 × B > M` and `2 × B ≤ M`; and `K / 4` (16) when `2 × B > M`. A
pool that finds at most a quarter of main's blocks keeps 64; one that finds most of them pays at most 17
outputs a block. Reason: at a high share of the blocks a larger `K` no longer steadies a small miner's income,
while the block space its outputs take grows in proportion (§6.3, §18.2).

The coinbase is then: version 1, one input with the null prevout and sequence `0xFFFFFFFF` ([TX-6]), these
outputs, `lock_time = mh(S)` ([TX-7]), and the witness item `cb_witness` (§5.2). Every node rebuilds it from the
share chain and checks it against the header as §5.2 says.

### 6.3 How many outputs fit

**Count (proved).** At most `K_eff + 1` outputs, so at most 65. Let `x = K_eff × W_p / W_par`. Every direct lock
holds at least `W_par / K_eff`, so there are at most `K_eff − x` of them, and as their number is whole, at most
`K_eff − ceil(x)`; the lottery has `k = ceil(x)` points; together at most `K_eff`, and the finder adds one. The
bound is reached when the pot holds many locks of similar weight (§18.2: 400 equal miners). (The first version
of this section said `K + 2`; the bound is `K + 1`.) With the populations of §18.2 a block has 5 to 31 outputs.

| Coinbase with `n` P2PQH outputs (`n` ≤ 252) | Weight |
|---|---|
| fixed part: version 4, input count 1, null input 40, output count 1, lock time 8 bytes | 54 B × 4 = 216 WU |
| witness: item count 1, item length 1, an item of 45 bytes (37 to 100 are allowed) | 47 WU |
| each output: value 8, lock version 1, program length 1, program 32 bytes | 42 B × 4 = 168 WU |
| **65 outputs** | **11,183 WU, 1.4 % of a block** |
| 65 outputs with the block's header and a one-byte transaction count ([BLK-4]) | 11,667 WU |

**By policy (proposed).** 65 outputs, the header and the transaction count need 3,667 WU more (3,675 WU with 253
transactions or more) than the 8,000 WU that `getblocktemplate` leaves for them (`COINBASE_WEIGHT_RESERVE`). The
share-chain node keeps the template's transactions in their order and drops them from the end until
`4 × (120 + len(CompactSize(n))) + the coinbase's weight + the kept transactions' weights ≤ 800,000` and
`n ≤ 4,096`, where `n` counts the coinbase. The template is ordered by ancestor fee rate ([POL-8]) and a child
always follows its parent, so dropping a tail never leaves a child without its parent. With main's blocks nearly
empty today this costs nothing; with full blocks it costs the pool the fees of about two-thirds of an ordinary
payment (one is 5,820 WU, `docs/ECONOMICS.md`) per block. An optional `getblocktemplate` parameter for the
coinbase's weight would avoid the trimming (§12, RPC only).

**Why `K` = 64, falling to 32 and 16 (proposed, after §18.2).** Checked against the encodings
(`crates/ltr-primitives`): an output is 42 bytes (168 WU) to create; spending a P2PQH output takes an input of
40 bytes and a witness of 5,268 bytes (`[pk 1,952 B, sig 3,309 B]` with their counts), 5,428 WU or 1,357 vB, and
no rule lets inputs share a key or a signature, so gathering many outputs into one payment does not lower it. A
block holds 800,000 WU. Spending one pool block's `n` outputs therefore takes `n × 5,428 / 800,000` of a block:
44.1 % for 65 outputs, 87.5 % for 129. A pool that finds a fraction `f` of main's blocks creates at most
`1,440 × f × (K_eff + 1)` outputs a day, and spending them takes `f × (K_eff + 1) × 0.68 %` of all block space:
with a fixed `K` of 64 up to 44 % when the pool finds every block; with the steps of §6.2 at most 11.5 % at any
`f` (11.0 % at a quarter of the blocks with 65 outputs, 11.2 % at a half with 33, 11.5 % at all with 17). In
payout terms the pool acts as an operator pool with a minimum payout of about `V / (K_eff + 1)`: 0.077 LTR at
64 and 0.29 LTR at 16, against the operator pool's default of 10 LTR (`docs/POOL.md`). Spending such an output
costs about 1,357 units at 1 unit/vB and 135,700 units at 100 units/vB (0.017 % and 1.7 % of 0.078 LTR). What a
larger `K` buys is a steadier income for miners in the pot, and §18.2 shows it buys that only while the pool
finds a small share of the blocks. `K`, its steps and their thresholds are parameters of the share chain (§17),
fixed at its genesis.

### 6.4 Small miners: the lottery (proposed)

The pot is paid to `k = ceil(W_p × K_eff / W_par)` points (at least 1, since `W_p > 0`). Let
`seed = TaggedHash("LTR/p2plottery", chain id ‖ parent share id)` and `u` = `seed` read as a big-endian 256-bit
integer, modulo `W_p`. The pot's locks are taken in **seed order**: ascending by
`TaggedHash("LTR/p2plotorder", seed ‖ lock encoding)` compared as bytes (then by lock encoding, should two be
equal). In that order lock `i` covers the weight positions `[C_i, C_i + w_i)`, with `C_0 = 0` and
`C_(i+1) = C_i + w_i`. Point `j` (`0 ≤ j < k`) falls at position `floor((j × W_p + u) / k)` and pays
`floor(P_pot × (j + 1) / k) − floor(P_pot × j / k)` units to the lock whose interval contains it. The points pay
`P_pot` exactly, each at least `floor(P_pot / k)`, which is at least 781 units.

- **Expected value is exact.** Whatever the order, an offset uniform over `[0, W_p)` puts on average
  `w × k / W_p` points on a lock of weight `w` (each point's position is uniform and the points are `W_p / k`
  apart), worth `P_pot / k` each: `P_pot × w / W_p ≈ V × w / W`, its PPLNS amount up to rounding. The order is a
  tagged hash of the seed, so it tells nothing about `u`.
- **No dust.** Each point pays at least 50,000 units or about `V / (2 K_eff)` (0.039 LTR at 5 LTR and
  `K_eff` = 64), whichever is smaller: the pot is paid at all only when it is at least 50,000 units, and with two
  points or more each gets more than `V / (2 K_eff)`. A direct output gets at least `V / K_eff`; the finder's own
  output, about `V / 4,321` (0.0012 LTR at 5 LTR), is the smallest, and stays above 25,000 units while `V` is at
  least about 1.1 LTR.
- **What the draw depends on.** The seed and every input of the draw (the pot's locks and weights, `W_p`,
  `W_par`, `K_eff`, `k` and the order) are functions of the chain id and the parent share alone. The new share's
  lock, its uncles, its main parent, its time, its transactions, `V` and its extranonce enter none of them (`V`
  scales the amounts, never which lock a point falls on). What a miner can still choose is the parent, and with
  it the draw. Each way of doing so has a price, measured in §18.4:
  1. *An older parent* (the tip's parent or grandparent): the share becomes an uncle and loses 20 % of its
     weight, worth `0.2 × p_b × V` in later blocks, where `p_b` is a share's chance of being a block; the draw it
     buys matters only if the share is a block, with the same chance `p_b`. It pays only when the new draw is
     worth `0.2 × V` more to the miner, about 13 points at `K_eff` = 64, which seed order makes practically
     impossible.
  2. *A tip of equal work* (a natural fork, 1–4 % of shares in §18.1): free, the better of two draws; the gain is
     too small to measure reliably (§18.4).
  3. *Withholding a found share* to keep the current parent's draw for the next block: it costs the share,
     worth `p_b × V`, to change a draw that is worth at most `p_b × P_pot` to it, so it never pays.
  4. *Placing its locks against the spacing:* with the pot in lock-encoding order (the first version), a miner
     that picks its addresses and the work on each can put its locks at the same phase of every point spacing,
     so that a draw pays it all of its points or none; with a choice of three parents it then took about twice
     its fair reward in a constructed case (§18.4). The seed order, new with every parent, removes this.

  The first version of this design drew the lottery over the share's own window; because `u` is taken modulo
  `W_p`, any choice that changed `W_p` then gave the miner a new draw, and the simulation measured what choosing
  among them gains (§18.4).
- **What it means for a phone (illustration, not a forecast).** In a pool of 20 kH/s, a phone at 30 H/s holds
  about 6.5 shares of the 4,320 (0.15 % of the weight, below 1/64): in each pool block it wins about 0.078 LTR
  with a probability of about 10 %. Mining solo it would wait for whole blocks of 5 LTR, 64 times rarer.

### 6.5 What maturity means (decided)

Every payout is a coinbase output: it appears in the miner's wallet in the block, as immature, and can be spent
1,000 blocks later (about 16.7 h; 100 on testnet). A main reorganisation that replaces the block removes its
payouts, as for a solo block. A miner who stops still receives payouts for up to 12 h (the window) and can spend
the last about 29 h after stopping. The wallet already counts immature coinbase outputs apart
(`crates/ltr-wallet`), and light wallets find them, since filters cover coinbase outputs ([P2P-20]).

**A block's payouts do not depend on its share's fate (proposed; §18.9, item 9).** A main block that commits to
a share pays exactly its coinbase, the split of the parent's window it was built on, whatever then happens to
its share in the share chain: if the share is orphaned there, named as an uncle or not, the block's payouts
stand, and the share chain neither credits nor debits anyone for them. The share counts in the share chain as
any other share, by its weight, with nothing added for being a block. Reason: the coinbase is on the main chain
and nothing in the share chain can change it, and every expected payout in §18 counts it so.

### 6.6 Transactions and fees (proposed)

Each miner chooses the transactions of its own shares (its own node's template; a phone mines empty blocks, as
the Lataris Miner does today). Share-chain nodes do not validate a share's transactions unless the share is a
block (§7.3): a `coinbase_value` below the subsidy makes the share invalid (§5.7, rule 5), and an overclaimed one only
makes the block invalid, which costs its miner as much as everyone, and weight in the window depends on work, never on
value. A phone cannot check a block's transactions and accepts a share that is a block without them; if it ever follows a branch through an invalid block, the
full nodes' branch, which refuses it, outgrows it, and the phone moves to that branch by the fork choice, losing
only the shares it mined on the other (§15).

## 7. Verification cost and denial of service

### 7.1 Order of checks (proposed)

Cheap checks first; the RandomX hash only when everything else holds.

1. Size cap (a share message is at most 1,219 bytes), decoding exactly ([SER-5]) with the ranges of §5.1.
2. Not already known (by id); not known invalid.
3. Chain id (the parent is the chain id exactly when `height` is 1); parent known, and the main parent and
   uncles known (otherwise fetch them; at most 64 shares wait as orphans, each at most 20 minutes); `height` is
   the parent's plus 1; the parent is valid. A share with an invalid ancestor or uncle is invalid.
4. `share_bits` as §5.3 computes it; time rules (§5.6); main parent, `bits`, `mh` and `coinbase_value` (§5.7).
5. Uncles (§5.4).
6. The coinbase rebuilt from the parent's window (§6.2, kept incrementally, and the pot's seed order computed
   once per parent: with 4,320 different locks in the window about 2 ms on a desktop for the first share on a
   parent and 0.03 ms for every other, §18.12) and checked against the header with both branches and `cb_witness`
   (§5.2).
7. **Within budget** (§7.2), RandomX-LTR of the header under the key [POW-2] gives the main parent's child is
   at most the share target.
8. If it also meets the main target, `target(header.bits)`: §7.3.

A share that fails a step is invalid, except the clock limit of §5.6 and a missing parent, main parent or uncle,
which make it wait, and an empty budget, which makes it wait with no score (§7.2).

*Made exact by Stage 1 (§18.11):*

- **Within step 4** the main parent's `bits` and the header's time against the main parent's median time past are
  checked first, since the ceiling needs a valid `header.bits`; then rule 5 of §5.7, `share_bits`, the share chain's median, and
  rule 3 of §5.7. The clock limit is checked after step 5, so a share that is both invalid and too new is invalid.
- **Which ids are remembered as invalid** (step 2). The share data, the witness item and the branches are bound to
  the id only through the coinbase, which step 6 rebuilds. A copy of a valid share with other share data or
  branches has the same id, so a failure before step 6 that depends on them, and any failure of step 6 itself,
  refuses the message without remembering its id. Failures that depend on the header alone (the main parent's
  `bits`, the time against its median time past) and failures after step 6 (the proof of work) are remembered.
  Without this a peer could get a valid share refused by sending a damaged copy first; a node's block checks
  guard blocks the same way (`ConsensusError::is_mutation`).
- **How many are remembered.** Every such header costs its sender nothing, so the memory is bounded: the last
  4,096 ids of headers wrong in themselves and, apart from them, the last 4,096 ids whose proof of work failed. The
  first kind cannot push out the second: forgetting a header costs one comparison when it comes again, forgetting
  a failed proof of work costs a hash, and pushing one out takes 4,096 others, each a hash the budgets of §7.2
  have let through. A forgotten id is never taken as valid: its share is checked and refused again, and a share
  built on it waits for its parent instead of being invalid.

### 7.2 Budgets (proposed)

A forged share passes every cheap check (anyone can build a coinbase for the tip's window) and costs nothing to
make, and 15 ms (desktop) to tens of ms (phone) to reject, so step 7 is metered as the node meters headers
([P2P-30], reusing `powbudget.rs` and its token buckets). The rule (proposed; §18.9, item 7):

1. **Both buckets.** Every RandomX check of a share takes one token from the bucket of the sender's network
   group ([P2P-9]) in the sender's direction (outbound: a peer this node connected to; inbound: one that
   connected to it) **and** one token from the global ceiling of that direction. If either is empty, the share
   is set aside with no score and asked for again after 2 seconds.
2. **The tip lane** replaces both: a share whose parent is the node's best share, sent by an **outbound** peer
   whose group owes no hashes, takes one token from the lane if it has one, and nothing else. Inbound peers never
   use the lane.
3. **A failed proof of work** scores 100 ([P2P-10]): the peer is disconnected and its address discouraged for
   24 hours.

| Bucket | Rate | Burst |
|---|---|---|
| per group, inbound | 1 hash/s | 20 |
| per group, outbound | 20 hashes/s | 4,400 (a window) |
| all inbound | 4 hashes/s (desktop); phones and laptops accept no inbound peers | 100 |
| all outbound | 60 × cores, at least 200 (desktop); 15 (phone) | 8,800 |
| tip lane (outbound peers only) | 2 hashes/s | 20 |

*Made exact by Stage 2:* the table counts hashes of the fast path. A share whose proof of work fails is hashed once
more by the reference path before anybody is blamed ([P2P-30]), which costs about eleven of them, so a forged share
is charged 12 and may overdraw its buckets, which then give nothing until that is paid off. One network group that
sends only forged shares therefore gets two of them hashed at once and one every 12 seconds after that. The tip lane
also closes while the group, or the ceiling of its direction, is in debt.

*The budget is asked before step 6 too* (a second pass over Stage 2's engine). Step 6 sorts the pot once per parent,
up to about 4 ms on an old parent (§18.12). Asked only before the hash, an empty budget would have set such a share
aside with no score after that work, and 64 inbound peers with five shares a second each could have kept more than
one core busy at no cost. Now a share whose parent is known, and which no budget would let through to the hash, is set
aside before step 6.

*Miners that can only connect out* (a third pass). To every node but their own they are inbound peers, and with the
table alone they would compete for four hashes a second with whoever sends most. Two rules decide who gets the next one:

- **Earned hashes.** A share whose proof of work holds earns the host that brought it (an IPv4 address or an IPv6 /64)
  four hashes, 20 at most, for a day. Its next shares use those first; they count against the outbound ceiling, not
  against the inbound one. The first forged share from that host takes all of them away.
- **Turns.** Otherwise a hash goes to the network group that was served longest ago, and to a group that sent a forged
  share within ten minutes only when no other waits. What waits stays where it is, up to 16 shares a peer, instead of
  being dropped and asked for again.

A flood by newcomers gets no hash more than before. What it can still do: make an honest newcomer's first share wait
for the groups that connected before it and have not been served yet, each for one forged share, or three seconds; if
such groups held all 63 other places, that would be about three minutes. Within one group there are no turns, so hostile
peers in the miner's own group (an IPv4 /16) are worse for it: with five of them its first share took 38 seconds, with
twenty 218, and those after it 0.2 seconds or less. Sixty groups of one took 152 seconds, and 180 when each cut peer came
back from a new group; eight groups of twelve 4.5. A miner that can choose connects out to nodes of several groups, and
one of them is enough.

**The honest path.** Honest shares reach a node from its outbound peers, which the node chose, through their
groups' outbound buckets and the outbound ceiling. Inbound peers can spend neither. An outbound peer can spend
them only with valid shares, which cost real work at the share target, or with one forged share, after which it
is disconnected and the address manager picks a replacement in another group; it cannot open a new outbound
connection itself. Nothing depends on the tip lane: it only lets the next share through first when the outbound
buckets are busy with a sync, and since only outbound peers can use it and each forged share costs one of them
its connection, a forger cannot hold it empty. A node with one honest outbound peer therefore keeps receiving the
honest chain, whatever its inbound peers send.

The honest load is about 0.12 shares a second (one main-line share per 10 s plus uncles), so these buckets leave
room for catching up and bound what an attacker can make the node compute: on a desktop, at most a few percent
of one core from inbound peers.

### 7.3 A share that is a block (proposed)

A share that meets the main target is accepted into the share chain **only together with its full block**. A
node that receives such a share without its transactions asks the sender for the block (`getfullblock`) and
accepts the share only once it has it, then relays block and share together and submits the block to Lataris
(`submitblock` on a desktop, a P2P `block` message on a phone, as `ltr-light-miner` already does). A miner's own
block is handed in before its share is checked: the share may still wait for an uncle, the block may not.

**The share is judged by the block alone.** Its header and both roots must be the share's, and it must keep every
main rule that the block and its header's ancestors decide: [BLK-2] to [BLK-5], [BLK-9], the coinbase's height
([TX-7]) and the rules of a transaction by itself. Every node finds the same answer there, phones included, at any
time; a block that breaks one of these rules makes the share invalid for everybody. What the node's own main chain
answers when the block is handed in decides nothing: it depends on the tip that node has at that moment (refused
on one node, stored on another), and two honest nodes would keep two share chains for good. So a block whose
transactions spend what does not exist, are not signed, or pay their miner too much still gives its share the
weight of any other share, and no more. That gains its miner nothing: the same hash on a sound block would have
earned the same weight and a coinbase besides. It costs the pool one block, as the withholding described below
does, and it shows: each node counts the blocks its main chain refuses.

**Who has the blocks later.** A node that joins needs the main blocks among the shares of two windows (§8.6), a day's at
ten seconds a share. The pool's nodes give them from their own Lataris nodes, which keep a block off the main chain as
long as any other: for good, and a node that prunes for 2,880 blocks, two days, at least. (After a pause of more than a
day the older ones can therefore be missing at nodes that prune; one that does not has to be among the peers.) What a
Lataris node refuses because of its parent it does not keep at all, though the share counts. So a pool node keeps the
blocks of shares that its Lataris node refused itself, on disk, 64 MiB at most. Without that, two main blocks, one that
spends what does not exist and one on top of it, would keep every new node out for a day. A copy that is damaged is
removed when it is read, and a joining node that finds its own copy damaged asks its peer for the block.

This stops a miner from being credited for a share while it keeps the block, because the share *is* the block,
and a share that meets the main target gets no weight until the block is public. It does not stop the classic
block-withholding attack on pools: a miner can discard every share that meets the main target and publish the
others, and is then paid for its other shares while contributing no blocks. The simulation measures what that
gains (§18.5). Mining on an older main parent has the same effect, and within the depth of §5.7 it cannot be
forbidden either.
The rule also does not work the other way round: a miner can publish a main block that carries a share
commitment and keep the share itself private (§18.3). A node counts, as a metric and a warning of §9, every main
block whose coinbase witness item begins with `"LTRP" ‖ 0x01` and whose share it has not received within 60
seconds of the block: such blocks mark a private branch (or a share chain the node does not follow, since the
commitment does not show its chain id). Phones cannot check what a block's transactions spend; they rely on the
main chain (the block appears there or it does not) and on full-node peers (§6.6).

## 8. The network

### 8.1 Separate network, shared code (proposed)

A separate P2P network, not new messages in `latarisd`: the node stays as it is, a share-chain bug cannot reach
it, and nothing in SPEC §7 changes. The code is shared: `ltr-p2p`'s v2 transport ([P2P-12]–[P2P-14], with the
first four bytes of the chain id as its magic, so a share-chain node and a Lataris node never mistake each other),
its address manager ([P2P-9]) and anchors ([P2P-15]), its PoW budgets ([P2P-30]) and its token buckets. Only v2
is spoken; there is no v1 fallback.

*Made exact by Stage 2 (§18.12).* `ltr-p2p` holds two kinds of code: pieces with no knowledge of blocks (transport,
address manager, ban list, anchors, budgets, buckets, eviction, wire types), and the node's connection loop and
handler, which are written in terms of blocks, headers, transactions and the node's events. Three ways to share it
were weighed:

| Option | For | Against |
|---|---|---|
| **Use the pieces, write a small connection of the share network's own** (chosen) | No line that `latarisd` runs changes; the share network's connection speaks v2 only and is short | Two connection loops to keep in step with [P2P-11]'s limits |
| Make the node's connection loop generic over the messages | One loop | A large change to code that is live on main, for a library no program uses yet |
| Copy what is needed | Independent | Two copies of a transport and an address manager, where a fix can miss one |

The chosen one changes `ltr-p2p` only in what it lets others use: `powbudget` and `evict` are compiled without the
`node` feature too, and the `PeerId` type moved to `util`. `ltr-p2pool` depends on `ltr-p2p` without that feature,
so it does not depend on `ltr-node` or `ltr-chain`.

### 8.2 Messages (proposed)

`version`/`verack`, `ping`/`pong`, `getaddr`/`addr` as in SPEC §7, and:

| Message | Payload |
|---|---|
| `shareinv` | up to 256 share ids |
| `getshares` | a locator (as [P2P-4]) and a stop id; answered with up to 500 shares |
| `shares` | the ids of the shares that answer a `getshares`, up to 500, in the order they follow |
| `share` | a share |
| `getfullblock`, `fullblock` | a share id; the share and its whole Lataris block |
| `getmainhdrs`, `mainhdrs` | a main block's id and a number; its header and its nearest ancestors' |
| `getmainblock`, `mainblock` | a main block's id; the block |

New shares are pushed to peers that want them (they are small); a peer that has the share already ignores it
after step 2 of §7.1.

*Made exact by Stage 2* (`net/message.rs`, `testdata/p2pool/messages.json`). A payload is decoded exactly ([SER-5]):
nothing may be left over, and a count is checked against its cap before anything is read.

| Command | Payload | Largest payload (bytes) |
|---|---|---|
| `version` | [P2P-2]'s, with `protocol` = 1; `services` = 0; `start_height`: the best share's height; `relay`: push new shares to me | 1,024 |
| `verack`, `getaddr` | empty | 0 |
| `ping`, `pong` | `nonce` u64 | 8 |
| `addr` | [P2P-8]'s, up to 1,000 | 34,003 |
| `shareinv` | `vec<id>`, up to 256 | 8,195 |
| `getshares` | `locator: vec<id>`, up to 101, newest first and ending with the chain id, then `stop: id` | 3,265 |
| `shares` | `vec<id>`, up to 500 | 16,003 |
| `share` | the share (§5.1) | 1,219 |
| `getfullblock` | `id` | 32 |
| `fullblock` | the share, then the block | 1,219 and a block message of [P2P-1] |
| `getmainhdrs` | `last: id`, then `most` u8, 1 to 32 | 33 |
| `mainhdrs` | `last: id`, as asked, then a byte: 1 and `vec<header>`, up to 32 of 120 bytes, each the parent of the next, the last one `last`, or none: the peer does not have it; 0 and nothing: it cannot tell now | 3,874 |
| `getmainblock` | `id` | 32 |
| `mainblock` | the block | a block message of [P2P-1] |

- **`shares` is new.** Without it the asker could not tell an answer that has ended from one that has stalled, or a
  share that answers it from one that is pushed. It comes before the shares it names; an empty one means "nothing to
  send". Each share is then a `share` message of its own, so the largest message stays the size of one share.
- **`stop` may be on any branch.** The answer is the chain that ends in `stop`, from the last share of it that the
  locator names, oldest first and each share after its uncles, so that the receiver never has to wait for one of
  them. The chain id, or a share the answerer does not have, stands for
  the answerer's best share: the asker then learns of a chain it may not know.
- **Main headers travel here too.** A Lataris node hands out the headers of its active chain only, so a node whose
  Lataris node never saw a block that lost its race could not get that header anywhere, and would stop for good at
  the first share that names it. It asks the peer that has the share: first for the one header, then, if its
  Lataris node does not have the parent either, for 32 more at a time and 129 at most. What comes back is checked as
  any main header ([BLK-6], [BLK-7], [BLK-8], [POW-1]), its proofs of work within the sender's budget (§7.2); what
  each header asks of its child is computed from the branch and the Lataris node's own headers below it. A header
  that is wrong, or not the one the answer names, costs its sender the connection. An answer names its question, because a
  peer can be asked for several headers at once: one that comes after the node has stopped waiting is ignored, one that
  was never asked for scores 20. A peer that does not have the header is not asked again in this search; one that cannot
  tell now is asked again after 2 seconds. A header that nobody can give is left alone for a minute, and twice as long
  after each further time, up to 16; until then an answer that needs it is not asked for again from the peers that were
  asked. A peer that was not is asked at once.
- **The parent of a share's block.** A Lataris node cannot take a block whose parent it lacks. The node fetches the
  parent from a peer that has the share, at most six in a row, and hands them in from the oldest on. The share does
  not wait for that (§7.3). Only a main block that a share names, or the parent of one just given, is handed out.
- **An answer of 496 shares or more is not the end:** a share and its uncles are never split between two answers, so
  a full one can end up to four short of 500.
- **A locator that has only the chain id in common** with a chain whose beginning is no longer kept is answered from the
  lowest share that every peer keeps, three windows and five shares below the end (§10), without uncles that hang
  still lower.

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

### 8.6 Joining, and loading another chain (proposed)

A peer is *apart* when its answer begins with a share whose parent this node does not have, or can no longer check. Its
chain is then loaded beside the node's own, into a store of its own, and takes the own chain's place only if it is worth
more (§5.5). One chain is loaded at a time; a chain of a peer the node chose itself takes the place of one of an inbound
peer.

1. **Shares.** `getshares` with the chain id alone brings three windows and five shares, uncles included. At most five
   times as many shares as that and 1,024 more are taken, 65,849: every share may name four uncles. A pool makes few by
   itself, but an uncle costs only the work of its own target, and on the light main parents of §9 that is little. A
   smaller limit would let one party keep everybody from joining for as long as it finds such uncles. Of each share,
   everything that costs no hash and needs no window is checked: the commitment, the times its target comes from, the
   share target, the header's time, the main parent and its depth, the uncles. A chain whose first share carries a time
   further ahead of the node's clock than a share's own may be (§5.6) is left: its schedule would stand still until that
   time comes, and every target be harder than the one before. Nothing is held against its peer, since the wrong clock
   may be the node's own; it is asked again as below.
2. **What it claims** is compared (§5.5). A chain that would not win even if all of it were true is left without a hash.
3. **Sixteen coinbases** of the two newer windows, of shares the peer cannot foresee, as in step 6. How many lots the pot has
   (`K_eff`, §6.2) depends on which shares are main blocks, and only the hashes tell that; a coinbase therefore holds if it is
   the right one for any of `K`, `K / 2` and `K / 4`. A header that was hashed for something else is found out here: real
   work under made-up shares, as every header of the main chain has it, or the pool's own headers with other data. Else
   each peer that shows them would cost the node the hashes of a whole chain. A chain in which a part `f` of the coinbases
   is wrong gets past this with a chance of `(1 − f)^16`, however long it is, and 3 % at a fifth, which is the part of the
   shares on the line itself where each names four real uncles; a wrong payout lock or weight makes every coinbase of the
   next window wrong. With 4,320 different locks in the window one takes 3 ms and all sixteen 50 ms on a desktop core,
   where the hashes of a whole chain take three minutes, and 16 minutes with every uncle there can be.
4. **Every proof of work**, one hash at a time between the node's other work, in an order the peer cannot foresee. With a
   part `f` of the shares forged, the first is met after `1 / f` hashes on average, and the peer is discouraged. The
   order goes by RandomX keys, of which three windows on the test network have up to four: a key's cache takes about a
   second to make, and a node holds one or two. First come 64 shares of each key, drawn at random, then the rest of each,
   so a chain needs at most two caches for each key, and shares forged under one key alone are met among the first ones
   too.
5. **The blocks** of its shares that are main blocks and not on the node's active main chain, from the node's own
   Lataris node or from the peer (§7.3), the oldest first. One that came from the peer is handed in to the node's own
   Lataris node, so that this node can give it to the next one that joins.
6. **All coinbases** of the two newer windows. For the oldest one they cannot be rebuilt, since the window before it is
   gone; its shares are there to rebuild those after them, count for nothing in the comparison, and are why three windows
   are kept and not two.
7. The comparison again; then the chain is the node's.

**What is taken on trust of the oldest share**, when the chain's beginning is gone. Its parent did not come, so three things
that follow from the parent cannot be compared with it: its height, its `behind` and its `latest_time`. `behind` has to lie
between the `−A` and the `D` of §5.3, and the share target has to be the one that follows from it. So whoever makes up the
beginning of a chain chooses for it a target between the floor and one `2^48` times as hard as the first share's, and no
more: the weight of a share is the work its target asks for, and every proof of work is computed. A chain that begins as
far ahead of its schedule as it may asks for main blocks for a day (§5.3). `latest_time` is no more than 60 seconds ahead of the
node's clock.

*The height.* Nothing depends on it but that there is a next one: neither the schedule nor a target (§5.3). So a made-up
height harms nobody, unless it is so large that the numbers end. A fixed limit would only move that end to where the limit
is: a chain that begins just below it is taken, grows past it, and from then on nobody could join it. So the limit
moves: the height is at most the latest time that a share may have by the node's clock, now and 60 seconds, a share a
second since the year 1970. A chain grows by a share in ten seconds, so the limit runs away from it. It is asked of the oldest
share alone, and by who joins alone: a node that has the chain goes on with it, also after a restart. A height above it
is too early and not invalid, as a time ahead of the clock is: the node asks again later, and holds nothing against the
peer.

A made-up chain that begins at that limit and grows by more than a share a second is ahead of it for a while, in which nobody
can join. How long, with shares at their mean times: it can be `(D + A) / T` shares faster than its schedule
at most, 9,946 on main at 1 MH/s and 8,640 on the testnet, and the clock gains nine shares every ten seconds. From as
far behind as can be, that is 19 minutes with 1 MH/s, 44 minutes with 100 MH/s, and 3.1 hours if all of them came at once.
To stay ahead costs twice the rate every 200 seconds, 262,144 times as much after an hour. Shares at the ceiling do not move the
schedule on; to find one a second on the lightest main parents of §9 takes 1.9 times the rate of the whole network on the testnet
and 58 times on main, for as long as it is to last. Nothing has to be done for it to be over.

All else is checked as in any share, its commitment, its main parent with the
bits, the key and the median time that go with it, its time and its proof of work. Not checked are, of the first four heights,
the rules on the uncles they name, of the first eleven the median
of the times before, of the first the depth of its main parent below its parent's, and the coinbases of the oldest
window. The first four heights are dropped when the load is complete, and the rest of that window counts for nothing in the
comparison.

What the node's own chain has is not computed a second time: a share it has under the same header, with the same target,
has its proof of work, and one that it has checked in full has its block too. Other data under the header of a share
checked in full is refused at once, since a header commits to one share, and its peer is discouraged. So a peer that shows
a running node its own chain, as it is or changed, costs it no hash. The same holds for a node that joins, from the second
peer on: a header has one hash, whatever data is under it, and the hashes of the shares of loaded chains are remembered
after the chains are gone, a whole chain's worth of the newest whatever uncles it names, and 131,698 at most, 9.7 MB: each
of them cost a share's work. A peer that shows the pool's own headers, or others with enough work, over other data costs no
hash if one of the sixteen coinbases shows it. If they miss it, since only a few shares are changed, the first such peer
costs the hashes of the chain and the next ones what is new since.

A peer has 60 seconds for each answer, after which it is disconnected without a score, and 10 minutes for all. A chain
that came too slowly or was not worth more is loaded again after 10 minutes, then 20, up to about 10 hours. What has come
of the chain of a peer the node chose itself is kept for an hour, with the proofs of work computed and the blocks seen: when
that host is back, or its time comes again, the load goes on after its last share. If the host follows another chain by
then, it begins anew. There is one such part for each host, so nobody who hangs up in the middle takes another's place, and
33 MB for all of them; beyond that the largest goes first, and is loaded from its beginning the next time. A chain
of 13,000 shares has 5 to 7 MB, and one of 65,849, with four uncles at each share and few transactions, about 30. Nothing
is kept of an inbound peer's, and a chain of more than 33 MB is taken only from a peer the node chose itself.

An inbound peer that is apart has five minutes to come over by itself. After a chain of an inbound peer that was no better,
none of its network group is loaded for nine times as long as that one took, and none of any inbound peer for as long as it
took; among those that wait, the group whose turn was longest ago is next. So one group takes a tenth of the node's time at
most, all inbound peers together a half, and an honest inbound peer waits for one chain of each other group: up to 20
minutes for each, if they give their chains as slowly as they may.

After joining, or after it was away, a node does not mine (`mine_on` answers nothing) before peers of three network groups
that it chose itself have shown their chains, or two minutes have passed with none of them still being asked, or half an
hour in any case: the first chain it was shown need not be the pool's.

## 9. Attacks and what the design does

| Attack | What the design does | What remains |
|---|---|---|
| **Block withholding** (submit shares, hide blocks) | A share is a block when it meets the main target, and it gets weight only with its full block public (§7.3), so no share is credited while its block is kept | A miner can discard its shares that meet the main target and publish the rest. That only loses inside the pool; with part of its hash rate mining outside, it gains about 2 % at 30 % of the network and 7 % at 50 %, once main's difficulty has adjusted (§18.5). The share chain can show a lock that finds far fewer blocks than its shares predict, not prevent it |
| **Share withholding / selfish share mining** | Uncles pay orphaned honest shares 80 %, and their work counts in the fork choice, so the honest chain that names them outweighs a private one | Modelled (§18.3): the strongest strategy found (stubborn mining, Nayak et al.) gains from between 20 and 25 % of the pool's hash rate: about 2 % at 25 %, 9 % at 30 %, 21 % at 40 % and 32 % at 50 %. Eyal and Sirer's strategy gains nothing at 30 %. No variant of the fork choice tested lowers the strongest gain at every size |
| **Sybil** (many identities) | Payouts follow work, never identities; peer slots are limited per network group, with anchors | Eclipse, next row |
| **Eclipse** (feed a miner a private share chain, so its blocks pay the attacker's window) | Outbound peers in distinct groups ([P2P-9]), anchors, optional pinned peers ([P2P-16] style); three groups heard before a node that joined mines (§8.6); a node that knows the pool's chain leaves it only for one that is worth more (§5.5); main blocks with the pool's mark that are missing in the node's chain are counted, and the app warns when that happens, when the share chain's apparent hash rate falls far below its recent level or when peers disagree | An attacker who controls every peer of a node that joins and mines at the share target can do this until the user notices |
| **A private chain, shown when the pool has paused or to nodes that join** | Work counts only at the main block it was made on, and a node remembers what its own chain was worth (§5.5) | A node that ran through a pause of 12, 24 or 48 hours is taken over by a chain made all the time with half, a third or a fifth of the pool's rate; one that joins after a pause of two windows by any chain (§18.13, §15) |
| **Time-warp on the share chain** | The schedule's clock is the latest time so far (§5.3): an old time changes nothing, and one ahead is bounded by the clock + 60 s, so a warp gains at most a factor of 2^(60/1,800) in difficulty | After a pause, a party that finds the first shares can show it in steps that are not skipped: with 60 % of the rate the work before it still gets 95 % of its pay. One that mines alone shortly before the pool is back needs the work of two or three shares to take 6 to 22 % of that pay, most of it for the pool's first hour and not for itself (§18.14, §15) |
| **Main parents whose time is ahead** (a main block may say a time two hours ahead, and its child's target is then easier: 16 times on the testnet, 3 % on main) | A share at the ceiling does not move the schedule on (§5.3), so the others' shares stay as they are; a share's main parent is at most 10 blocks behind its parent's (§5.7) | Shares on such a parent count by their work and are no blocks of the main chain: the party is paid with the pool and brings it nothing, as one that mines on an older main parent or drops its blocks (§18.5), and in the long run loses as much for each hash as the others. A short burst on the testnet loses less than it takes: an hour with as much rate as the network, in a pool that is all of it, is paid 1.14 times what the same work brings alone, and the others' work of the 12 hours before 0.77 times (mean of 12 runs). It never pays better than mining for the pool with the same rate, which brings 1.31 in that hour. A side branch of such blocks that is more than 10 blocks higher than the active chain, and holds the best share, stops the others' shares until that chain is near enough (§5.7); each of its blocks costs the party the work that its own target asks for |
| **Mining ahead of the pool's start** | Every share's main parent comes after the main block that the parameters name (§5.7, rule 4) | What is mined between that block and the day the programs are given out; everything, if the parameters name none |
| **Invalid-share flood** | Cheap checks first, RandomX budgeted per group and globally, a score of 100 for a bad proof of work (§7) | A flood spread over many network groups slows catching up, within the global ceilings |
| **A majority miner joins** | It is paid its share of the work, like everyone; small miners keep their expected income with far less variance. Each miner still picks its own transactions | With more than half of the share chain's work it can orphan others' shares and take the window (§15) |
| **A majority miner ignores the pool** | Nothing to do: the pool finds its share of main's blocks and splits those | The pool's income is its share of the hash rate |
| **A majority miner orphans pool blocks on main** | Not a share-chain question: the same as against a solo miner | §15 |
| **Grinding the lottery** | Weight-based, seeded by the parent, every input of the draw taken from the parent's window, the pot in seed order (§6.2, §6.4) | The choice of parent: an older parent never pays (it costs the 20 % uncle penalty); a free choice between tips of equal work gains at most about 0.1 % (§18.4) |

## 10. What a phone or a laptop stores and downloads

| | Laptop or desktop (with its node) | Phone (light client) |
|---|---|---|
| Main chain | its full node | headers, as the Lataris Miner already keeps them (`docs/LIGHT.md`) |
| Share chain kept | three windows and five shares, 12,965 and their uncles (about 13,000–13,500 at the uncle rates of §18.1): 5–16 MB on disk (400 to 1,219 bytes a share); what the own chain was worth: 77 KB (§5.5) | the same |
| First sync | the same shares: 5–16 MB, and up to 500 shares that show that the two chains do not meet | the same |
| Verifying the first sync | about 13,000 × 14.7 ms = 191 s on one thread in light mode, about 21 s in fast mode (1.6 ms a hash) | about 5–11 minutes on one thread (**unknown**: to be measured on phones) |
| Ongoing | about 10,000 shares a day: 4–12 MB a day received, and the pool's main blocks that the node's own Lataris node does not have yet; verification about 0.2 % of a core | the same; a "Wi-Fi only" setting |
| Memory | RandomX as for mining (the dataset can verify too) | the 256 MiB cache the light client already shares |

**What peers can make a node keep** (Stage 2). Six things grow with what a peer sends or does not read. Each has a limit,
the first two in bytes as they travel:

- What has arrived and is not handled: 1 MiB from an inbound peer, 8 MiB from an outbound one (§18.12).
- What waits to be sent: 4 MiB and one message to a peer, 96 MiB to all. Past the first limit the peer is cut, past the
  second the one with the most is. An honest peer whose line stands still is therefore cut when 4.4 MiB wait for it, six
  blocks of the largest size, and 62 peers that ask for blocks and read nothing have 46 MiB kept for them until they are
  cut. A block that goes to many peers is one copy. An answer goes on only while less than 256 KiB wait, a block that a
  peer asked for included.
- Shares that wait for something else: 64, without their blocks, which are fetched when the share can be checked. The
  same holds for an answer that waits as a whole: it gives up its places in the first limit and its blocks with them. A
  block read into its parts can take ten times the memory of its bytes, so the blocks peers ask for are read from the
  node's main chain one at a time.
- A chain that is loaded beside the own one (§8.6): one at a time, 65,849 shares at most, 80 MB if all are of the largest
  size. From an inbound peer 33 MB at most, 500 bytes for each. And parts of others whose peers are gone, for an hour,
  33 MB together. A chain with few uncles has 5 to 7 MB.
- The hashes of the shares of chains that were loaded and not taken (§8.6): 131,698 at most, 9.7 MB, and 1 MB of a chain
  with few uncles.
- Main headers that came from peers: 4,096 and up to 256 more, 522 KB, on disk as well; 2 MB at most, if the shares kept
  need more of them (§18.12), those that only side branches need going first.

Measured (`tests/net_tcp.rs`, release build; the largest block of the main network's rules, 770,300 bytes, in the shape
that takes the most memory): 64 inbound peers that send all the node takes bring its process from 8 to 59 MiB; when 64
shares with such blocks wait, it is at 24 MiB; with 64 peers that read nothing while the pool finds twelve such blocks
in a row, at 79 MiB at most (up to 95 MiB when a block is counted once for each peer), and by the eleventh block they
have all been cut. What the system keeps for the sockets is not in these figures.

Every node verifies every share's proof of work, phones included: a phone fed unchecked shares would mine
blocks that pay whoever forged them. The share chain is kept on disk, so a restart verifies only what is new.

While the shares on disk are ahead of the computer's clock, by more than the 60 seconds of §5.6, the node does not open them
and leaves the file as it is. There are two reasons for it. The clock is behind, as after a start before it is set: then the
file opens once it is right. Or the clock was ahead when the shares were stored: then no other node takes them before their
time has come, and one of them, found while the clock was a day ahead, would keep the file shut for a day. The main chain
tells the two apart. When its newest block is less than an hour old by this clock and no more than 60 seconds ahead of it,
the clock is right. The node then leaves out the shares that are ahead of it, and all that is built on them or names one
as an uncle, and goes on with the rest. The file as it was stays beside the new one as `shares.ahead`, one such file, until
the next time; where it cannot be kept, nothing is left out.

A main chain that stands still tells nothing: when its newest block is more than an hour old, a clock that is right and one that
is ahead look alike. Where every miner of a pool that is all of its network has stopped, no other block comes before they
mine again. So an old block that stays the newest for two minutes ends the waiting too, and the node goes on without the
shares that are ahead, as if the clock had been shown to be right. The first of the two reasons rarely looks like this:
to a clock that is behind by more than the time since the newest block, that block is in the future. A clock that is behind
while the main chain stands still looks right as long as that block's time is within the hour before it, and then shares
found since are left out although they were good. They come again from the peers, and `shares.ahead` has them.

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
| [TX-3] at least one output | `coinbase_value` is at least 1, so the split makes at least one output (§6.2) |
| [TX-6] one witness item of 0–100 bytes | The item is 37 to 100 bytes (55 with `ltr-miner`'s extranonce) |
| [TX-7] coinbase lock time = height | The coinbase is built so |
| [BLK-2], [BLK-3] coinbase first, merkle and witness roots | Built as every miner builds them |
| [BLK-4] weight ≤ 800,000 | A 65-output coinbase is 11,183 WU; the template is trimmed to fit (§6.3) |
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

1. The tags `LTR/p2pchain`, `LTR/p2pshare`, `LTR/p2plottery` and `LTR/p2plotorder`, listed in [HASH-2]'s table
   as the other non-consensus tags are, so no future rule reuses them.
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
| 0. Simulator | A discrete-event model of the share chain: latency, uncles, ASERT, PPLNS and lottery, selfish share mining, uncle choice against the lottery, budgets (`scripts/p2pool_sim/`) | The interval, window, `K`, uncle depth and penalty hold up; the gain of selfish share mining and of uncle grinding is small, or the parameters change here. **Done: §18** (`K` and the lottery's inputs changed) |
| 1. Core library | `ltr-p2pool` without network: encodings, validation, ASERT share target, split and lottery, coinbase builder, template trimming; vectors and an independent Python reference (as `scripts/vectors/`) | The checklist of §18.10: exact sums on generated windows; at most `K_eff + 1` (65) outputs; a 65-output block built from a share chain is accepted as the tip by a regtest node and checked under main's parameters: **no consensus change**. **Done: §18.11** (`crates/ltr-p2pool`, `scripts/vectors/p2pool_ref.py`) |
| 2. Network | Transport and address manager reuse, messages, sync, relay, budgets, full-block rule; multi-node tests with latency and hostile peers | Nodes converge; withheld main-target shares get no weight; an invalid-share flood stays within budget while honest shares still arrive: from outbound peers within half a second, from inbound miners the node knows too, and the first one of a miner it does not know within the turns of §7.2. **Done: §18.12** |
| 3. Desktop and testnet | `ltr-miner --p2pool`, the local endpoint, metrics; the testnet share chain | Real uncle rates and verification times match the simulator; payouts arrive and mature on a public chain. **The jobs and `ltr-miner --p2pool` are built: §18.15** |
| 4. Phones and apps | `ltr-light-miner` p2pool mode, the desktop and Android screens, translations | First-sync time, battery and data use on real phones (the unknowns of §10) |
| 5. Main | The main share chain's genesis and seeds, after the owner's approval | — |

## 15. Honest limits

- **It does not remove a majority miner.** It gives small miners a fair alternative to both solo mining and an
  operator pool. The hash rate of the largest party is unchanged unless more independent hash rate arrives; the
  swap condition (1) is met by that, not by this design.
- **A majority of the share chain controls the pool**, and a large minority profits from withholding shares. A
  party with more than half of the pool's work can orphan everyone else's shares and take the window; in the
  model, one with more than about a quarter of it gains by stubborn share mining (§18.3), at its peers' expense. The
  app shows when one payout lock holds more than half the window, and the share chain's uncle rate; miners can
  then move to another share chain (a new chain id), as Monero's miners did with "mini".
- **Same expected income as solo**, less variance: the pool is paid only for the blocks it finds. Miners whose
  share of the pool is below 1/4,320 still see lumpy payouts, and the lottery adds variance by design in exchange
  for no dust.
- **Block space and coins.** Up to 1.4 % of each pool block goes to payouts; payouts add coins to wallets and to
  the UTXO set, and spending them costs about 1,357 vB each (ML-DSA).
- **Privacy.** Payout addresses and their work are public in the share chain and in every pool block. Miners
  should mine to an address used for nothing else.
- **Phones trust full-node peers** for the validity of a block's transactions (§7.3).
- **A pause of the pool helps a private chain.** Nodes that ran through it ask for a good part of the pool's rate; nodes
  that join after a pause of a window or more, or were away for more than two windows, see less of what was there, and
  after two windows without shares they take any chain (§18.13). If the pool's own nodes are all off for more than two
  windows and somebody has begun another chain meanwhile, they go over to that one. In the first day of a chain, while its
  first share is still kept, cumulative work alone decides, as in any chain.
- **A pool that falls into two parts and shrinks at the same time** comes together slowly: each part remembers a rate
  that neither has any more. Two halves of a pool with 80 % of its old rate need some 20 minutes, with 40 % most of a day,
  with 20 % three to four days (§18.13).
- **A night in which only a part of the pool mines** lets the shares get as light as that part is small, and when the rest
  comes back, its first hour makes many of them: with a tenth of the rate left for 12 hours, the work from before gets
  60 % of its pay, and the first hour after 2.3 times as much as usual. Only a full stop is skipped (§5.3, §18.14).
- **A party that is back shortly before the pool** can undo a part of that skip with the work of two or three usual shares:
  the work from before a stop of 12 hours then gets 76 % of its pay where the pool has 10 MH/s, 83 % at 1 MH/s and 92 % at
  100 kH/s instead of 98 %, and the first hour after up to 1.6 times as much as usual. The party itself gains little: 1.06
  times the usual pay for its work with 1 % of the rate for an hour, 1.4 times with 10 % (§18.14).
- **A pool below the floor**, 6,554 H/s, makes a share in more than 10 seconds, and its window is as much longer. When it is
  stronger, its schedule starts from there (§5.3).
- **Where main's target is much easier than main's rate**, as after a jump of it, every share is a main block for a time
  (§5.3, the ceiling), until main's target has followed. If the pool is all of the network, whose rate grows 10, 30
  or 100 times at once, that lasts 5, 10 or 12 hours on main's rules, with 540 to 1,060 shares an hour meanwhile instead of
  360. On the testnet and in main's launch period (up to height 43,200), where main's target adapts about as fast as the
  pool's, it does not happen (§18.14).
- **Liveness needs participants**: seed nodes to find peers, and enough miners for the share chain to be worth
  attacking less than it is worth using.

## 16. Open questions

1. A phone's light-mode hash time and the first sync's time, battery and data use (**unknown**, stage 4).
2. Real propagation time and uncle rate at 10-second shares. **Modelled in stage 0** (§18.1): at the assumed
   delays 1–4 % of shares are orphaned and nearly all are named as uncles; a phone keeps about 99 % of its fair
   share and a 500 ms link about 98 %. The real values stay **unknown** until stage 3.
3. `K` = 128 against 64 or 256, and the window of 4,320 against 2,160 shares. **Answered by stage 0** (§18.2):
   the window holds; `K` is changed to 64, and by the second pass made to fall to 32 and 16 when the pool finds more
   than a quarter or a half of main's blocks (§6.2). To be confirmed on testnet.
4. The gain of selfish share mining and of uncle choice against the lottery. **Answered by stage 0** (§18.3,
   §18.4) for the strategies modelled, and corrected by the second pass: selfish share mining pays from between 20
   and 25 % of the pool's hash rate (stage 0 said about 30 %, for Eyal and Sirer's strategy only); the strongest
   strategy found, stubborn mining, gains about 9 % at 30 %, 21 % at 40 % and 32 % at 50 % (stage 0: about 6 %
   at 40 % and 15 % at 50 %). Uncles, and the fork choice's counting of their work, keep the gain far below what
   it is without them. Choosing the finder's lock and uncles against the lottery gained up to 1 % with the draw
   over the share's own window and nothing with the draw over the parent's window, now adopted; choosing the
   parent gains under 0.1 %, and the pot's seed order removes a layout that paid nearly double.
5. Who runs the seed share nodes on testnet and main (owner decision).
6. Whether to add the `getblocktemplate` coinbase-weight parameter, or keep trimming (proposed: trim first).
7. Whether a mini chain is needed at the main genesis (proposed: no, decided by the criterion of §13).
8. Whether the UTXO growth of §6.3 is acceptable at a high pool share, or `K` should fall with the pool's share
   of main's blocks. **Answered by the second pass** (§6.2, §6.3, §18.2): with a fixed `K` of 64, a pool of many
   similar miners that found every block would need 44 % of block space to spend its payouts; `K_eff` now falls
   with the pool's share of the blocks, which bounds that at about 11.5 % at any share. The thresholds are to be
   checked against real payout spending once a pool finds a large share of main's blocks.
9. How a new node starts from peers that have dropped the beginning of the chain, and how two chains without a common
   share in store are compared. **Answered by Stage 2** (§5.5, §8.6, §18.13): every share carries what
   its target is computed from (§5.1), a node loads three windows and checks two of them in full, and chains are compared
   by their work at the main blocks it was made on.

### 16.1 To settle before the parameters are frozen

A rule or a number that changes later makes another share chain: its id differs, the shares of the old one count for nothing
in it, and everybody has to change programs at once. On the test network that is allowed at any time. For main, each of these
is settled first, with what the test network has shown:

| | What | Recommended |
|---|---|---|
| 1 | The limits of the schedule: `D` at the floor, and `A` ahead (§5.3) | Keep both as built. `D` follows from `genesis_bits` and the floor and is a number of the encoding; whoever sets one of those computes it again. `A` is a day and a number of its own. No pool gets there by mining: the furthest in any run was three and a half hours. It bounds what a made-up beginning (§8.6) can do to those who follow it, to a day in which every share has to be a main block; half a day would do as well and leaves less room for what was not simulated |
| 2 | The gap that counts, `G` = 1,800 s, and the party that starts shortly before the pool (§18.14) | Keep one half-life. The party cannot be stopped by a rule on gaps: what it does follows from a window counted in shares (3) |
| 3 | A window by count or by work, and its length | By count, 4,320. The one variant by work that was tried paid 83 % after a pause of 12 hours but 50 % after 48. A better one has to be simulated first: it changes the window, the split, the lottery and what a node keeps |
| 4 | The floor and `genesis_bits` | Keep the floor at main's `pow_limit`. `genesis_bits` from the rate of those who have said that they will mine from the first day, rather too low than too high: ten times too low settles in 67 minutes, ten times too high in 2.6 hours (§18.6) |
| 5 | The first share: its earliest time or its main parent, and who mines it | The start block (§5.7, rule 4), about 100 deep on the day the programs are given out; no earliest time beside it. Anybody may mine the first share. What is mined between that block and that day can be mined ahead, so that time is kept to hours |
| 6 | `K` and the steps of `K_eff`, the pot floor, uncles and their penalty | Keep 64, 4 and 2, 50,000 units, 4, 3 and a fifth, unless the uncle rate of the test network is above 10 %. The steps are checked again if one pool can be expected to find a quarter of main's blocks |
| 7 | A main parent at most 10 blocks back, the median of 11 times; the limit of 60 s and the policy on arrival (§5.6, §5.7) | Keep them. The last two decide nothing about validity, but nodes that differ in them follow different shares for a while: the 60 s is a number of the encoding, and the policy uses the depth that is one |
| 8 | Lock versions of payouts, the encoding of a share and its limits, the layout of the witness item | Keep 0x01, 0x02 and 0x05, and the layout. A new lock version of the main chain needs a new share chain; no field is kept free for it, since the old programs could not check it. What a phone or another program wants in the witness item has the 63 bytes of the extranonce |
| 9 | Which rules of the main chain judge the block of a share (§7.3) | The list of §7.3, as it stands on that day. If one of these rules changes on main, old and new nodes of the pool part at the first block that one takes and the other does not: a change of main's rules needs a new share chain with it, from the same height |
| 10 | The version byte of the encoding | It goes up with every change of a rule that is no number, however small, also on the test network. Main begins with the version that the test network ran last |
| 11 | The comparison of two chains (§5.5) | It is not a rule on shares and not in the encoding, but nodes that compare differently can stay on different chains. The same in every program from the first day; a change goes up with the version byte |
| 12 | That a share at the ceiling does not move the schedule on (§5.3) | Keep it as built. It is a rule without a number, so the version byte alone would show a change. With it a party that mines on main parents whose time is ahead pushes nobody, and after a jump of the pool's rate of 10 to 100 times every share has to be a main block for 5 to 12 hours on main, as long as main's own target needs, and not at all in main's launch period. No limit on the number of shares meanwhile: it would let blocks be found that are no shares |
| 13 | The tags of §12, and the messages of §8.2 | The tags are part of every id and never change. The messages have a version of their own in the handshake and may grow; what a share or a list of shares looks like in them is frozen with 8 |
| 14 | The least a share's block pays (§5.7, rule 5) | Decided: the subsidy at its height, by the main chain's own function. It is a rule without a number, so the version byte shows it. A change of main's subsidy needs a new share chain with it, as in 9 |

## 17. Parameters (all proposed)

The parameter encoding of the chain id (§5.1) is these fields, in this order, little-endian as §5.1. The
ports are not part of it: they are where nodes meet, not what a share must satisfy. Stage 0's verdict on each
value is in §18.7.

| Field | Encoding | Main share chain | Testnet share chain |
|---|---|---|---|
| Encoding version (1 while a share carried the start of its schedule, §5.3; 2 before rule 5 of §5.7) | u8 | 3 | 3 |
| Share interval (ASERT spacing `T`) | u32, seconds | 10 | 10 |
| ASERT half-life `L` | u32, seconds | 1,800 | 1,800 |
| Longest gap that counts `G` (§5.3) | u32, seconds | 1,800 | 1,800 |
| How far ahead of its schedule a chain can be `A` (§5.3) | u32, seconds | 86,400 | 86,400 |
| Floor (easiest share target) | u32, compact | `0x1f00ffff` (65,537 hashes) | `0x1f00ffff` |
| Genesis target `genesis_bits` (§5.3) | u32, compact | from `R0`, set at the owner's approval (**unknown**) | `0x1f00ffff` |
| How far behind the schedule can be `D` (§5.3); it follows from the values above | u64, seconds | from `R0` (13,057 at 1 MH/s) | 0 |
| Window | u32, shares | 4,320 | 4,320 |
| Shares of the median of the times (§5.6) | u8 | 11 | 11 |
| Uncles per share / depth / penalty divisor | u8 / u8 / u8 | 4 / 3 / 5 (20 %) | 4 / 3 / 5 |
| `K` (`K_eff` is `K`, `K / 2` or `K / 4`, §6.2; at most `K_eff + 1` outputs) | u16 | 64 (128 before §18.2) | 64 |
| Steps of `K_eff`: `K` up to one main block in so many, `K / 2` up to one in so many | u8 / u8 | 4 / 2 | 4 / 2 |
| Pot floor | u64, units | 50,000 | 50,000 |
| Future time limit | u32, seconds | 60 | 60 |
| Main parent depth | u8, blocks | 10 | 10 |
| Most transactions of a block, the coinbase included | u16 | 4,096 | 4,096 |
| Payout lock versions (each with a 32-byte program) | Vec<u8>, ascending | 0x01, 0x02, 0x05 | the same |
| The main block the chain starts at (§5.7, rule 4), or none | `0`, or `1`, u32 height, 32-byte id | set with the genesis | set with the genesis |

The encoding is 65 bytes, 101 with a start block. Every number that a rule uses is in it, so two programs whose rules
differ in one never have the same chain id, and never meet: the id is the first thing two nodes compare. What is not a
number is fixed by the encoding version: the encodings of §5.1 (the longest share, 1,219 bytes, follows from them), the
coinbase layout of §5.2 and §6.2, the formula of the share target and the order of its limits, the rules on uncles,
times and main parents, the split and its lottery, and the tags of §12. The version goes up with every change of one of
these.

| Ports (not encoded) | Main share chain | Testnet share chain | Regtest |
|---|---|---|---|
| Share network / local miner endpoint | 47360 / 47361 | 47460 / 47461 | 47560 / 47561 |

## 18. Simulation results (Stage 0)

Status: **model results.** The simulator in `scripts/p2pool_sim/` (its README says how to run each experiment)
models the share chain as this document proposes it. Every number below comes from that model, with the delays
and hash rates stated; none is a measurement of a network. The real orphan rates, verification times and
behaviour of phones are measured in Stage 3 on the testnet share chain. The full tables are in
`scripts/p2pool_sim/results/`; every run is reproducible from base seed 20261220.

Two models are used. The **engine** gives every miner a node with its own view: fork choice by cumulative work
(uncles' work included, ties to the first seen), ASERT share targets, up to 4 uncles at most 3 heights below,
propagation delays drawn per delivery (access delay of each end, a 50 ms core, two relay hops, lognormal jitter,
the receiver's verification time). Rewards are the exact expectation over main-block luck: every share, on any
branch, is a main block with a probability proportional to its work, and pays its window. The **linear model**
has no latency and no forks; it computes the split and the lottery of §6.2–6.4 exactly, in units, and is used
for `K`, the window, grinding and block withholding.

### 18.1 Interval, latency and fairness (§16, item 2)

Engine, 4 runs of one day per row. `today`: one miner with 85 % of the pool, 16 desktops (8 %), 4 slow links
(2 %), 19 phones (5 %; more than real phones, so that their shares can be counted). `no big miner`: the same
tail alone. Delays ×1: one-way access 10 ms (big miner), 40 ms (desktops), 500 ms (slow links), 200 ms (phones);
verification 1.6 ms, 15 ms, 15 ms, 100 ms. ×3 triples the access delays. *Orphaned*: not on the final chain;
*lost*: orphaned and never named as an uncle. *Efficiency*: a class's share of the credited work divided by its
share of the work it found (1 is fair; ± is a 95 % interval over runs).

| Population, delays | Interval | Orphaned | Lost | Phones' efficiency | Slow links' efficiency |
|---|---|---|---|---|---|
| today, ×1 | 5 s | 1.45 % | 0.006 % | 0.978 ± 0.008 | 0.962 ± 0.014 |
| today, ×1 | **10 s** | 0.93 % | 0.003 % | 0.986 ± 0.003 | 0.977 ± 0.007 |
| today, ×1 | 20 s | 0.48 % | 0 | 0.992 ± 0.001 | 0.985 ± 0.008 |
| today, ×3 | **10 s** | 1.97 % | 0.023 % | 0.969 ± 0.008 | 0.932 ± 0.045 |
| no big miner, ×1 | 5 s | 8.07 % | 0.189 % | 0.990 ± 0.003 | 0.972 ± 0.019 |
| no big miner, ×1 | **10 s** | 4.32 % | 0.061 % | 0.995 ± 0.002 | 0.982 ± 0.009 |
| no big miner, ×1 | 20 s | 2.28 % | 0.006 % | 0.998 ± 0.001 | 0.993 ± 0.003 |
| no big miner, ×3 | 5 s | 18.61 % | 1.336 % | 0.979 ± 0.013 | 0.879 ± 0.044 |
| no big miner, ×3 | **10 s** | 10.17 % | 0.357 % | 0.991 ± 0.001 | 0.948 ± 0.014 |
| no big miner, ×3 | 20 s | 5.11 % | 0.071 % | 0.994 ± 0.004 | 0.979 ± 0.009 |

- Nearly every orphaned share is named as an uncle: at 10 s, at most 0.06 % of shares are lost with the ×1
  delays and 0.36 % with ×3. No share in any run had more than 4 eligible uncles.
- What latency costs a miner is almost entirely the 20 % penalty on its orphaned shares (efficiency ≈ 1 − 0.2 ×
  its orphan rate). At 10 s a phone keeps 98.6–99.5 % of its fair share with the ×1 delays and 96.9–99.1 % with
  ×3; a slow link of 500 ms keeps 97.7–98.2 %, and at 1.5 s about 93–95 %. The best-connected miners gain what
  the others lose: 0.2–0.4 % for the big miner, 0.6–1.5 % for desktops when there is no big miner.
- A dominant miner makes the others' shares orphan more often (its own shares are never late for itself), but
  the total orphan rate falls, because most shares are its own.
- 5 s doubles the orphan rate and the loss of slow miners; 20 s halves them but doubles the window's length in
  time. **The 10-second interval holds.** The 20 % penalty is the price of latency; §18.3 weighs it against
  selfish mining.

### 18.2 `K` and the window (§16, items 3 and 8)

Linear model, 5 runs of 8 days per population. `small`: 6 desktops (1.8 kH/s), 10 laptops (0.6 kH/s), 100 phones
(30 H/s), about 20 kH/s in all, finding 15 % of main's blocks. `all join`: the same with one miner holding 85 %
of the pool, which is the whole network. Ten phones at 30 H/s and five laptops join after one day and are
followed for the next six. Every block pays its parent's window with the pot in seed order (§6.2–6.4; the first
run of this experiment split the share's own window in lock-encoding order, which changed the figures below by
less than their noise except the phone's median first payout at `K` = 64, 7.1 h then and 5.0 h now). *Daily sd*:
the standard deviation of a day's payout divided by the fair daily amount. *First payout*: hours from joining to
the first block that pays the miner (it is spendable 1,000 blocks later). Window 4,320 unless stated.

| `K` | Phone daily sd, small / all join | Phone first payout, median / 90 % (small) | Outputs per block, all join | Outputs per block, 400 equal miners | Block space to spend a day's payouts, all join / 400 equal |
|---|---|---|---|---|---|
| 16 | 0.57 / 0.76 | 10.9 / 18.4 h | 4.9 | 17 | 3 % / 12 % |
| 32 | 0.43 / 0.70 | 8.4 / 14.2 h | 7.8 | 33 | 5 % / 22 % |
| **64** | 0.39 / 0.69 | 5.0 / 11.5 h | 13.6 | 65 | **9 % / 44 %** |
| 128 | 0.32 / 0.67 | 4.3 / 8.8 h | 20.4 | 129 | 14 % / 87 % |
| 256 | 0.30 / 0.67 | 4.2 / 8.2 h | 29.2 | 256 | 20 % / 174 % |

The last column assumes the pool finds every main block and every payout is later spent on its own: a
block's payouts then take `outputs × 5,428 WU` of the 800,000 WU a block holds (§6.3; this arithmetic was
checked against the encodings in `crates/ltr-primitives` and holds).

- **The lottery's expectation holds.** Over every configuration, what the followed miners were paid divided by
  the exact PPLNS amount of their window weight is within the 95 % interval of 1 (for example 1.001 ± 0.023 and
  0.999 ± 0.012 for phones in the small pool at `K` = 64 and 256; 1.000 ± 0.000 for laptops paid directly). The
  intervals pool miners of one run, who share its blocks, so they are somewhat narrower than independent runs
  would give; the exact check is the unit test, which takes every offset once.
- **A small miner's variance is set more by finding shares than by `K`, once the pool finds most blocks.** When
  the pool is the whole network a phone holds about one share per window: its daily sd is 0.67–0.70 at every `K`
  from 32 up, and it is paid nothing on 5–7 % of days; at 16 it is 0.76, with 11 % of days unpaid. In the small
  pool `K` matters more (0.30 at 256 to 0.57 at 16).
- **Outputs reach `K` + 1 only with many miners of similar size.** With today's shape of the hash rate a block
  has 5 to 31 outputs; with 400 equal miners it has `K` + 1, never more (the bound of §6.3, which the first
  version gave as `K` + 2). That is the success case of this design, and in it, at `K` = 128, spending the
  pool's payouts would need 87 % of all block space. Each miner in the pot receives one output per block in which
  it wins a point: at `K` = 64 a laptop at 0.45 % of the pool receives about 420 a day when the pool is the whole
  network, 128 at `K` = 16.
- **The window holds.** At `K` = 64, 2,160 shares instead of 4,320 give the same daily sd (0.38 against 0.39)
  and a first payout a little sooner, but halve the window in time, so that a phone's expected time per share
  exceeds half the window (the mini-chain criterion of §13) at half the pool hash rate. 4,320 shares (12 h)
  remain shorter than the 16.7 h maturity.
- **`K` = 64, falling with the pool's share of blocks (proposed, §6.2).** `K` = 64 halves the block space and
  the coins payouts create against 128, at the cost of a lumpier income for small miners in a small pool (daily
  sd 0.39 instead of 0.32) and no visible cost when the pool is the whole network. A fixed 64 would still need
  44 % of block space if a pool of many similar miners found every main block. Since in that case `K` no longer
  steadies anyone's income (0.69 at 64 and 0.70 at 32), `K_eff` falls to 32 when the pool finds more than a
  quarter of the blocks and to 16 above a half, which bounds the space at about 11.5 % for any share of the
  blocks. The price is paid only by a pool that finds most of the blocks: a phone's daily sd 0.76 instead of 0.69
  and 11 % of days unpaid instead of 6 %. A `K` that depends on the pool's share was considered against a fixed
  one and chosen because its input (how many shares in the parent's window met the main target, against how
  many main blocks the window spans) is exact on every node and costs one comparison.

### 18.3 Selfish and stubborn share mining (§16, item 4)

Engine, 8 runs of two days (after a 12-hour start) per cell. The attacker holds all its hash rate in one
well-connected node (10 ms); 12 honest nodes (8 desktops, 2 slow links, 2 phones) share the rest. Every run is
made twice on the same seed and network, once with the attacker honest and once attacking. A miner's *ratio* is
its expected reward share divided by its share of the work found (1 is fair); the tables give the attacking
ratio minus the honest one, in percentage points, ± a 95 % interval. Each block pays its parent's window (§6.2);
the first version of the engine paid the share's own window, and every row was rerun after the second pass with the
same figures at the precision shown.

**Eyal and Sirer's strategy**, measured in cumulative work: keep its own shares private, publish them all when
the honest chain comes within one share, publish up to the honest chain's work when further ahead, give up when
behind. It publishes its main blocks at once (§7.3 allows that while the share stays private) and names either
only its own orphaned shares as uncles or every eligible uncle.

| Attacker's share of the pool | No uncles | Proposed rules, names its own uncles | Proposed rules, names every uncle | Depth 6, names every uncle | Fork choice without uncles' work, names every uncle |
|---|---|---|---|---|---|
| 10 % | −53.2 ± 1.3 | −12.5 ± 0.6 | | | |
| 30 % | −2.8 ± 0.7 | −4.9 ± 0.6 | +0.2 ± 0.6 | −0.4 ± 0.6 | +2.4 ± 0.6 |
| 40 % | +26.2 ± 1.2 | +0.9 ± 0.4 | +5.6 ± 0.3 | +4.4 ± 0.5 | +16.0 ± 0.6 |
| 50 % | +88.4 ± 2.4 | +11.2 ± 0.4 | +15.0 ± 0.6 | +11.4 ± 0.2 | +82.8 ± 3.2 |
| 70 % | +41.8 ± 0.6 | +42.3 ± 0.6 | | | |

Other rows (`results/selfish.md`): depth 6 with own uncles −6.2, −3.1 and +2.5 at 30, 40 and 50 %; a penalty of
50 % with own uncles −14.1 at 30 % and +7.7 at 50 %; an honest miner that publishes every share but never names
another miner's share as an uncle −0.4, −0.1 and +0.3 at 30, 50 and 85 %.

**Stubborn strategies** (added by the second pass; Nayak, Kumar, Miller and Shi, "Stubborn Mining", 2016), measured
in cumulative work, with the proposed rules: *lead-stubborn* (L), when ahead and the honest chain gains, publish
only enough to tie, never to win outright; *equal-fork-stubborn* (F), a share found during a tie stays private
instead of being published to win; *trail-stubborn* (T*n*), when behind by up to *n* shares, keep mining the
private branch instead of giving up. All name every eligible uncle unless stated (`results/stubborn.md`).

| Strategy | 30 % | 40 % | 50 % | Honest shares orphaned / lost, at 40 % |
|---|---|---|---|---|
| Eyal and Sirer | −0.0 ± 0.4 | +5.8 ± 0.5 | +15.0 ± 0.6 | 34 % / 10 % |
| L | −5.1 ± 0.5 | +4.4 ± 0.6 | +17.9 ± 0.6 | 35 % / 15 % |
| F | +2.8 ± 0.4 | +10.2 ± 0.6 | +20.1 ± 0.5 | 39 % / 16 % |
| T1 | +0.5 ± 0.7 | +6.7 ± 0.5 | +16.3 ± 0.3 | 34 % / 10 % |
| L + F | −2.5 ± 0.6 | +8.5 ± 0.6 | +23.4 ± 0.8 | 41 % / 22 % |
| L + F + T1 | +2.6 ± 1.1 | +13.7 ± 0.7 | +27.7 ± 0.5 | 44 % / 23 % |
| **L + F + T2** | **+9.2 ± 0.9** | **+20.7 ± 0.6** | **+32.3 ± 0.5** | 50 % / 27 % |
| L + F, names its own uncles only | −17.2 ± 1.1 | −6.0 ± 0.3 | +10.3 ± 0.8 | 27 % / 15 % |

Near the threshold, and the strongest strategy under other uncle rules (same experiment):

| Strategy | 10 % | 20 % | 25 % | 30 % | 40 % |
|---|---|---|---|---|---|
| L + F + T2 | −12.3 ± 1.4 | −3.1 ± 1.0 | +2.0 ± 0.3 | +9.2 ± 0.9 | +20.7 ± 0.6 |
| L + F + T3 | | −10.0 ± 1.0 | −4.0 ± 0.5 | +4.1 ± 0.7 | +19.4 ± 0.5 |
| L + F + T1 | | −7.5 ± 0.7 | −3.2 ± 0.7 | +2.6 ± 1.1 | +13.7 ± 0.7 |
| F | | −3.7 ± 0.4 | −0.3 ± 0.4 | +2.8 ± 0.4 | +10.2 ± 0.6 |
| L + F + T2, depth 6 | | | +2.5 ± 0.8 | +8.1 ± 0.8 | +19.6 ± 0.6 |
| L + F + T2, penalty 50 % | | | +1.8 ± 0.8 | +10.2 ± 0.7 | +26.3 ± 0.7 |

- **Replaced by the second pass: selfish share mining pays from between 20 and 25 % of the pool's hash rate, not
  from about 30 %.** Stage 0 modelled only Eyal and Sirer's strategy and concluded that selfish share mining
  does not pay below about 30 % and gains about 6 % at 40 % and 15 % at 50 %. Those figures stand for that
  strategy, but the stubborn strategy L + F + T2 gains 2.0 % at 25 %, 9.2 % at 30 %, 20.7 % at 40 % and 32.3 % at
  50 %; every strategy modelled loses at 20 %. §9, §15 and §16 now give these figures.
- **Why stubbornness pays here.** Uncles make a lost race cheap for the attacker too: honest miners name its
  orphaned shares, which keep 80 % of their reward, and its branch, by naming the honest shares it races, carries
  their work in the fork choice. Staying in a race (F) or on a branch that is behind (T*n*) therefore costs it
  little, while an honest share that is orphaned and not named in time is lost to its miner. Naming only its own
  uncles (last row) lowers the gain by 13 to 15 points.
- **The fork choice keeps counting uncles' work in full** (§5.5). Against the three strongest strategies at 20,
  30 and 40 % (`results/forkrule.md`), counting a half, a fifth or none of it raises Eyal and Sirer's gain at
  40 % from 5.6 to 14–17 % and equal-fork-stubborn's from 9.9 to 21–23 %; a half or a fifth lowers L + F + T2's
  gain at 30 % from 8.9 to 2.8 and 0.7 % but not at 40 % (21.2 and 21.6 against 20.7 %). The best of the three
  strategies therefore gains 8.9 % at 30 % and 20.7 % at 40 % with uncles' work in full, and 5.8 % and 22.9 %
  with a fifth of it. Counting each share once, by leaving out of a branch an uncle that is the other branch's
  own share, changes the gains by at most 3 points. Every rule costs slow honest miners about the same in the
  latency model (efficiency 0.94–0.96).
- **Depth 6 or a 50 % penalty does not help against it.** Depth 6 changes L + F + T2's gain by about a point
  either way; a 50 % penalty raises it at 30 % and 40 %.
- **Uncles still keep the gain smaller than without them.** Without uncles Eyal and Sirer's strategy gains 26 %
  at 40 % and 88 % at 50 %: every honest share it orphans is lost.
- **Refusing to name others' uncles gains nothing**, even for a miner with 85 % of the pool: other miners name
  them within three shares. At 70 % an attacker takes the whole window, as §15 says a majority can.
- A strategy stronger than those modelled may exist; the figures above are lower bounds on what an attacker of
  each size can gain, in this model.

### 18.4 Grinding the lottery (§16, item 4)

Linear model, 4 runs of two days per row, `K` = 128, a grinder with 30 % of the pool against the small pool's
tail. Before hashing each of its shares the grinder knows the lottery's seed (it depends on the parent alone)
and evaluates every choice it has: which of its locks is the finder, and which eligible uncles to name. It keeps
the choice that pays its own locks most if the share is a block. With small locks, it sends 1 % of the pool's
work to them so that they sit in the pot. *Gain*: the grinder's extra reward over its default choices, as a share
of its fair reward. *Honest pot*: what the tail's pot locks receive in the grinder's blocks against the default
draw.

| Choices the grinder has | Gain, draw over the share's own window | Gain, draw over the parent's window | Honest pot, own-window draw |
|---|---|---|---|
| Uncles only (1 eligible per share) | 0.00 ± 0.00 % | 0 | 1.000 |
| Its lock, 4 small locks in the pot | 0.02 ± 0.01 % | 0 | 0.998 ± 0.000 |
| Its lock, 16 small locks in the pot | 0.37 ± 0.03 % | 0 | 0.965 ± 0.003 |
| Its lock, 16 small locks, 1 uncle | 1.00 ± 0.07 % | 0 | 0.951 ± 0.004 |

- The first version of §6.4 said that the choice of uncles was the only lever left. That was wrong: the seed is
  taken modulo `W_p`, and the finder's choice of lock (moving a small lock of its own from the pot to the direct
  set) changes `W_p`, so every such choice is a new draw. A grinder with no lock in the pot gains nothing; one
  that keeps small locks in the pot picks the best of several draws, gains up to 1 % of its income in these
  runs (more with more locks), and takes it from the small miners in the pot, who lose about 5 % of their
  lottery income in the grinder's blocks. The lottery is then no longer exact for them.
- **Change adopted in §6.2 and §6.4:** the direct set, the pot, `k` and the draw come from the parent's window;
  the share's own work is paid to its finder directly, and the uncles it names count from its children on. Then
  nothing the miner chooses about its own share (its lock, its uncles) enters its own draw, and the gain from
  those levers is 0 by construction, as the third column shows. The sums stay exact and the output bound is
  `K` + 1 (tested in `sim_test.py`). The cost is that an uncle's credit starts one share later.

**The lever that is left: the parent** (`results/parentgrind.md`). The first version of this section said a
miner gains nothing by its choice of parent because another parent puts its share on a losing branch. That is
incomplete: a block pays its window whatever its share's fate (§6.5), so only the share's 20 % uncle penalty is
at stake, and with a natural fork there is no cost at all. Linear model, 4 runs of two days per row, `K` = 64, a
grinder with 30 % of the pool that, before each of its shares, evaluates the draw of every parent it may take
and keeps the one that pays its locks most, net of the 20 % it loses on a non-tip parent (worth `0.2 × V` in
units of one block's payout, §6.4).

| The grinder's locks | Parents it can take | Gain, pot in lock-encoding order | Gain, pot in seed order | Honest pot, seed order |
|---|---|---|---|---|
| One direct lock + 16 small locks (1 % of the pool) | tip, tip − 1, tip − 2 | 0.00 % (never switches) | 0.00 % (never switches) | 1.000 |
| The same | and a free tip of equal work 4 % of the time | 0.02 ± 0.00 % | 0.02 ± 0.01 % | 0.998 ± 0.001 |
| 64 pot locks holding all its 30 % | tip, tip − 1, tip − 2 | 0.00 % (never switches) | 0.00 % (never switches) | 1.000 |
| The same | and a free tip of equal work 4 % of the time | 0.06 ± 0.01 % | 0.07 ± 0.02 % | 0.993 ± 0.001 |

| Constructed layout: the pot is the whole window, the grinder's 30 % in 64 locks, one at the start of each point spacing | Reward / fair, tip only | Reward / fair, tip, tip − 1, tip − 2 |
|---|---|---|
| Pot in lock-encoding order | 1.03 | **1.97** |
| Pot in seed order | 1.00 | 1.00 |

- **An older parent never pays.** A new draw moves a miner's points by a few at most, far from the 13 points
  (`0.2 × V`) a switch costs; no grinder in any run switched.
- **A free choice between tips of equal work gains about 0.1 % or less** of the grinder's income, taken from the
  pot's other miners (0.7 % of their lottery income in the grinder's blocks), and needs a natural fork, which
  the grinder cannot make without mining on it. This is left as it is: removing it would need a seed no miner
  knows before hashing, which a coinbase fixed before hashing cannot have.
- **Lock-encoding order could be exploited.** A miner that picks its addresses (so their encodings fall where it
  wants in the pot's order) and the work on each can put its locks at the same phase of every point spacing; a
  draw then pays it all its points or none, and a choice among three parents turns that into nearly twice its
  fair reward. Keeping such a layout while the window slides would take work, which the linear model does not
  model, but nothing in the first version prevented it. **Change adopted in §6.4:** the pot is ordered by a
  tagged hash of the seed and the lock, new for every parent, which makes the layout unplannable; the
  constructed case then gives 1.00, and the expectation stays exact.

### 18.5 Block withholding

A share that meets the main target gets weight only with its block public (§7.3), so a miner cannot be paid for
a share whose block it keeps. It can still **discard** its shares that meet the main target and publish the
others: it is then paid for its other shares and contributes no blocks, which is the classic block-withholding
attack on any pool. In a closed system this only loses: the attacker gives up the weight of its discarded shares
(a sixth of its shares when the pool is the whole network). It pays when the attacker also mines outside the
pool, because once main's difficulty has fallen to the hash rate that publishes blocks (main's ASERT half-life is
two days), its outside mining finds blocks more often. Steady state, computed and checked by Monte Carlo (8 runs
of 20 days: 0.963 ± 0.009 against 0.957 computed):

| The pool's honest hash rate | Others | The attacker | All its hash rate in the pool | Best part in the pool | Gain at the best part |
|---|---|---|---|---|---|
| 90 % | 0 | 10 % | −17 % | 0 | 0 |
| 70 % | 0 | 30 % | −17 % | 27 % | +2.4 % |
| 50 % | 0 | 50 % | −17 % | 37 % | +7.1 % |
| 30 % | 0 | 70 % | −17 % | 41 % | +10.1 % |
| 30 % | 60 % | 10 % | −21 % | 8 % | +0.2 % |
| 30 % | 40 % | 30 % | −34 % | 17 % | +2.0 % |
| 30 % | 20 % | 50 % | −33 % | 24 % | +4.7 % |

The gain is small below about a third of the network's hash rate and arrives only after main's difficulty has
adjusted. The design cannot close it: a miner cannot be kept from knowing that a share meets the main target
without a change to Lataris's proof of work, which this design does not propose (§12). What the share chain can
do is show it: a payout lock with `n` shares in the window and no block among them has probability
`(1 − p)^n`, where `p` is a share's chance of being a block, and the app's warnings of §9 can include locks that
fall far below their expected number of blocks. A miner that spreads its work over many locks escapes that.

What the rules close and what they do not, stated once: **closed**, being credited for a share whose block is
kept private (the share is the block, §7.3); **not closed**, discarding shares that are blocks (above), mining
on an older main parent so that its blocks are stale (§5.7, the same effect, visible in the share chain), and
publishing a block while keeping its share private, which is selfish share mining (§18.3: the share earns
nothing while private, and the block pays the private branch's window as any block pays its own, §6.5).

### 18.6 ASERT under hash-rate jumps, and the budgets

Engine, the no-big-miner tail at 20 kH/s, 3 runs per scenario. One well-connected miner joins after one day and
leaves after two. *Settled*: minutes until the share target stays, for 30 minutes, within 0.8–1.25 of the target
that gives 10 s at the new hash rate.

| Event | Settled after | Shares per second, first 5 min | Longest expected interval, first hour | Orphaned, first hour |
|---|---|---|---|---|
| Pool ×10 (a big miner joins) | 67 ± 15 min | 0.69 ± 0.02 | — | 1.7 % |
| Pool ×0.1 (it leaves) | 156 ± 18 min | 0.01 | 99 ± 21 s | 0.4 % |
| Pool ×2 | 46 ± 16 min | 0.20 ± 0.08 | — | 4.2 % |
| Pool ×0.5 | 58 ± 11 min | 0.07 | 19 ± 2 s | 3.7 % |

- **The half-life of 1,800 s holds.** A tenfold jump is absorbed within about an hour, and the orphan rate during
  it stays below 2 %, because most of the new shares come from the miner that caused the jump. A tenfold drop
  stretches shares to about 100 s for the first hour and settles in under three hours; the window, counted in
  shares, simply covers more time.
- **The budgets hold for honest traffic.** In the busiest second of any run one phone received 5 shares, in the
  busiest 10 seconds 18 and in the busiest minute 67 (the tenfold jump), against the tip lane's 2 a second with a
  burst of 20 and the outbound buckets of 20 a second per group. Checking them at 100 ms a share took at most
  11 % of one core in that minute. Floods of invalid shares were not simulated.

### 18.7 The parameters

| Parameter | Proposed | Result |
|---|---|---|
| Share interval | 10 s | **Holds** (§18.1) |
| ASERT half-life | 1,800 s | **Holds** (§18.6) |
| Floor (minimum share work) | `0x1f00ffff`, 65,537 hashes | Not tested beyond its arithmetic (`sim_test.py`) |
| Genesis target | `R0` × 10 s, or the floor | **New** (second pass, §5.3); what a wrong guess costs is measured in §18.6 |
| Window | 4,320 shares | **Holds** (§18.2) |
| Uncles per share / depth / penalty | 4 / 3 / 20 % | **Holds** (§18.1, §18.3); the fork choice keeps counting uncles' work in full, as no alternative tested lowers stubborn mining's gain at every size (second pass) |
| `K` | 128 | **Changed to 64** (§18.2), **falling to 32 and 16** with the pool's share of main blocks (second pass, §6.2) |
| The lottery's inputs | the share's own window | **Changed to the parent's window** (§18.4) |
| The pot's order | lock encoding | **Changed to seed order** (second pass, §18.4) |
| Pot floor, future time limit, main parent depth | 50,000 units, 60 s, 10 | Not modelled; the depth rule made the same on every node (second pass, §5.7) |

### 18.8 What the simulation cannot show

- **Real propagation.** Delays are a formula with assumed values, not TCP, bandwidth, relay topology or peer
  counts. The orphan rates scale with them; the ×3 rows show by how much. The 50 ms core is a regional figure: a
  network spread over continents adds about 100 ms one way, which for desktops is about what the ×3 rows add and
  for phones and slow links less.
- **Phones.** The 100 ms to check a share on a phone is an assumption, as are phones being online all the time;
  battery, data use and the first sync are Stage 4's measurements.
- **The main chain.** Main blocks are found at a fixed difficulty; stale main parents, main reorganisations, fees
  and transaction choice are left out.
- **Other strategies.** The attacks are the ones coded: Eyal and Sirer's selfish mining and the stubborn variants
  of Nayak et al. with two uncle policies, an honest miner refusing others' uncles, greedy grinders of the
  finder's lock, its uncles and its parent, steady-state block withholding. A cleverer strategy may do better;
  eclipse attacks and floods of invalid shares were not simulated, and keeping an aligned lock layout while the
  window slides (§18.4) was only constructed, not modelled.
- **Scale.** 13 to 41 nodes, one to eight simulated days per run, 3 to 8 runs per configuration.

### 18.9 What the modelling and the second pass found underspecified

Fixed in the text by Stage 0:

1. **Uncle depth.** "An ancestor at most 3 generations back" allowed only 2 heights; §5.4 now says 3 heights.
2. **The penalty's rounding and where an uncle counts.** §5.4 now states both.
3. **The lottery could be ground** through the finder's lock; §6.2 and §6.4 now draw it from the parent's window.
4. **Block withholding** was described as closed; §4, §7.3, §9 and §18.5 now say what the rules close and what
   they do not.
5. **A private share with a public block.** A selfish miner can publish a main block that commits to a share and
   keep the share private; §7.3 now says so and counts such blocks as a warning.

Settled by the simulation, with no change to the text:

6. **Fork choice and uncles.** Counting uncles' work in the fork choice lets a selfish miner gain a little by
   naming every uncle it can (§18.3), which raised the question whether it should count them at all. Without
   uncles' work in the fork choice selfish mining gains far more, and the second pass’s comparison of a half, a fifth
   and none of it, and of counting each share once, found no rule better against the stubborn strategies
   either, so §5.5 stays as written.

Left open by Stage 0 and closed by the second pass, each as a proposed rule with its reason where it stands:

7. **The budgets** (§7.2). Every check takes a token from the sender's group bucket and from its direction's
   global ceiling; the tip lane is open only to outbound peers and replaces both; a failed proof of work
   disconnects the peer. Honest shares always have the outbound path, which inbound peers cannot spend and a
   forger can spend only once per outbound connection the node chose.
8. **The share chain's first target** (§5.3). `genesis_bits` is in the parameter encoding, computed from the
   hash rate expected at the start; the testnet chain starts at the floor.
9. **A block whose share is orphaned** (§6.5) pays the window it committed to, and nothing in the share chain
   changes that.

Corrected or made exact by the second pass:

10. **The simulator's engine** counted every block as paying its own window, which the design had stopped
    saying; it now pays the parent's window. §18.3's rows, rerun with it, are unchanged at the precision shown;
    `kwindow` is rerun with the split as now specified (§18.2), which changed the first-payout times.
11. **The output bound** is `K + 1` (proved in §6.3), not `K + 2`, and the coinbase's fixed part is 54 bytes, not
    56: a full coinbase has 65 outputs and weighs 11,183 WU (the text said 66 and 11,359 WU).
12. **The pot's order** (§6.4, §18.4). Lock-encoding order let a miner align its locks with the points; the pot
    is now in seed order, with a new tag `LTR/p2plotorder`.
13. **The parent as a lever** (§6.4, §18.4). The text said another parent puts a share on a losing branch; a
    block pays whatever its share's fate, so the price is only the uncle penalty, and it is now measured.
14. **`K` and block space** (§6.2, §6.3, §18.2). The 88 % figure is right against the real encodings; `K_eff`
    now falls with the pool's share of main blocks, which bounds the block space payouts take at about 11.5 %.
15. **The main parent's depth** (§5.7) depended on each node's view and would have refused every old share
    during a sync; it is now a rule on the share chain alone (`mh(S) ≥ mh(P) − 10`) plus an arrival policy.
16. **ASERT's anchor** (§5.3). "Anchored at the share chain's genesis" gave no anchor time, since the genesis is
    not a header; the chain is now measured from share height 1 on, as [DIFF-1] anchors main at block 1, and the
    ceiling is applied after the floor (the testnet's main target can be easier than the floor).
17. **Encodings and limits** (§5.1, §5.2, §17). Ranges for every field (uncles in ascending order, a 34-byte
    lock, `coinbase_value` at least 1, 0 to 63 bytes of extranonce); branches of `ceil(log2 n)` hashes, at most
    12, under [HASH-4] (the text said up to 17); a cap of 4,096 transactions; a `form` byte for a full and a
    pruned share (dropped by Stage 2, §5.1); the parameter encoding (43 bytes then, 65 or 101 now), without the ports.
18. **Arithmetic** (§6.2). Exact integers (384 bits suffice), thresholds by multiplication, rounding down, locks
    compared by their encoding's bytes, the genesis' child paid alone, zero amounts making no output.
19. **Uncles, fork choice, time, checks** (§5.4–5.6, §7.1). Which ancestors can have named an uncle; uncles'
    full work in the cumulative work; no share-chain time bound for the first share; which failures make a
    share invalid and which make it wait.
20. **Phones and invalid blocks** (§6.6): a phone accepts a block share it cannot check and leaves a branch
    through an invalid block by the fork choice.
21. **Selfish share mining's threshold** (§9, §15, §16, §18.3). Stage 0 modelled Eyal and Sirer's strategy only
    and put the threshold at about 30 %; stubborn strategies pay from between 20 and 25 % and gain about twice as
    much above it. The rules are unchanged: no variant of the fork choice, depth or penalty tested does better
    at every size.

Still to be measured or decided, and where:

- real propagation, uncle rates and verification times: Stage 3 (testnet share chain);
- a phone's hash time, first sync, battery and data: Stage 4;
- `R0`, and with it the main chain's `genesis_bits`: the owner, at the approval of the main genesis;
- a flood of invalid shares against the budgets of §7.2, with hostile inbound and outbound peers: Stage 2;
- the thresholds of `K_eff` against real payout spending, once a pool finds a large share of main's blocks.

### 18.10 Stage 1 checklist

`ltr-p2pool`'s tests must prove each of these with exact values, and the vectors are shared with an
independent Python reference (as `scripts/vectors/`):

1. **Encodings.** ShareData and Share round-trip. Each out-of-range field is a decode error on its own: version
   other than 1, 5 uncles, uncles not strictly ascending, a lock version other than 0x01, 0x02, 0x05, a program
   not 32 bytes, `coinbase_value` 0, a witness item shorter than 37 or longer than 100 bytes, a branch longer than
   12, branches of different lengths, trailing bytes. A 1,220-byte message is refused before decoding; the largest
   share is 1,219 bytes.
2. **Identifiers.** The parameter encodings of §17 for main (with a test `genesis_bits`) and the testnet,
   their chain ids, `c` and the witness item, as vectors.
3. **Share target.** Equal to `consensus_ref.asert` with the share chain's parameters on generated chains, and:
   the first share takes `genesis_bits`; `t = 0` gives 1; the floor `0x1f00ffff`; the ceiling gives
   `header.bits` when ASERT is harder, also where main's target is easier than the floor; weight
   `floor(2^256 / (target + 1))`, 65,537 at the floor.
4. **Uncles and fork choice.** Each of the five uncle rules of §5.4 refused alone; credits `w − floor(w / 5)` and
   `floor(w / 5)` at the naming share's position; cumulative work with the uncles' full work; ties to the first
   received.
5. **Time.** The median of up to 11 times (element `n / 2`), none for the first share; a time beyond the clock
   + 60 s makes the share wait and is accepted later.
6. **Main parent.** Rules 1–3 of §5.7, rule 4 since Stage 2 and rule 5 since Stage 3, each refused alone; the arrival policy never marks a
   share invalid; a chain two windows old is accepted in a sync.
7. **Split.** On generated windows (weights up to 2^200, uncles, `V` from 1 to 2^63, finder in the direct set, in
   the pot and absent): the outputs sum to `V` exactly; there are at most `K_eff + 1`, and exactly `K_eff + 1` for a
   pot of many equal locks; none is 0; their order is amount down, then lock bytes up; the finder gets at least
   `floor(V × w_s / W)` and each direct lock exactly `floor(V × w / W)` (plus the finder's part if it is the
   finder); a pot under 50,000 units goes to the finder; the genesis' child has one output.
8. **Lottery.** For small fixed windows and every offset `u` in `[0, W_p)`, each pot lock's mean amount is
   `P_pot × w / W_p` within one unit; the points sum to `P_pot`, each at least `floor(P_pot / k)`; the seed order
   is as §6.4; a change of the finder's lock, its uncles, `V`, the main parent, the time or the extranonce moves
   no point to another lock.
9. **`K_eff`.** 64, 32 and 16 on either side of each threshold (`4B = M` and `4B = M + 1`, `2B = M` and
   `2B = M + 1`), with `M` never below 1.
10. **Coinbase.** The coinbase rebuilt from a share is the one hashed: its txid and wtxid folded with the
    branches give `merkle_root` and `witness_root` for blocks of 1, 2, 3, 5 and 4,096 transactions (odd last
    elements carried up); `lock_time = mh(S)`; it weighs 431 WU with one output and 11,183 WU with 65.
11. **Template trimming.** The kept transactions are the longest prefix of the template that fits 800,000 WU with
    the coinbase, the header and the transaction count, with at most 4,096 transactions in all; no child is kept
    without its parent.
12. **No consensus change.** A share chain built on a regtest node whose last share is a block with 65 outputs
    (a pot of at least 64 small locks) is mined to the regtest target, submitted with `submitblock` and accepted
    as the tip; the same block passes `ltr-consensus`'s block checks under main's parameters apart from proof of
    work and difficulty (800,000 WU, coinbase rules, maturity); its outputs are spendable after maturity.

### 18.11 What Stage 1 built and proved

Status: **built, tested, not deployed.** `crates/ltr-p2pool` is the core library of §11 without any network:
`params` (§17, the chain id), `share` (§5.1, §5.2), `target` (§5.3), `split` (§5.4, §6.1–§6.4), `coinbase` (§6.2,
§6.3) and `chain` (a store that validates shares in the order of §7.1 and keeps the fork choice of §5.5). It reuses
the chain's own code wherever the design does: [DIFF-1]'s ASERT, compact targets and work from `ltr-consensus`, the
encodings, transactions and merkle roots of `ltr-primitives` and `ltr-crypto`, and [BLK-7]'s median. It changes
no crate of Lataris. Its four tags are computed with [HASH-1]'s construction inside the crate; listing them in
[HASH-2]'s table (§12, item 1) waits for the owner's approval of the design.

**The checklist of §18.10, each point by a test with exact values:**

| Point | Tests (`crates/ltr-p2pool/tests/`) |
|---|---|
| 1. Encodings | `vectors.rs` (5 round trips; 20 refused encodings, each with one defect), `split.rs` `share_sizes_and_the_message_bound` (1,219 bytes; 1,220 refused before decoding) |
| 2. Identifiers | `vectors.rs` `identifiers_…` (encodings of 65 and 101 bytes, chain ids, `c`, witness items for main with a test `genesis_bits` and the testnet) |
| 3. Share target | `vectors.rs` `share_targets_…` (nine generated chains of 200 shares, two with gaps, two at the floor and one with times that go back; single steps at each limit of the schedule, with older times and with a parent at the ceiling; and ASERT's edges: 1 when it rounds to 0, the floor, the ceiling also where main's target is easier than the floor), `chain.rs` `the_first_share_takes_genesis_bits_…` (65,537 at the floor) |
| 4. Uncles and fork choice | `chain.rs`: each of the five rules refused alone, credits at the naming share's position, cumulative work with uncles' full work, ties to the first received |
| 5. Time | `chain.rs`: the median of up to 11 times on a chain whose times jump about, none for the first share; `now + 61` waits and is accepted later, `now + 60` at once |
| 6. Main parent | `chain.rs`: rules 1–5 each alone (rule 4 on side branches and in a loaded chain without its beginning: `main_rpc.rs`, `join.rs`; rule 5 in a loaded chain: `join.rs`, and at every height at which the subsidy changes: the reference's values), the key of [POW-2] (a share valid under one key is invalid under another), the arrival policy never invalid, a chain of 8,641 shares (two windows) accepted by a node two days later |
| 7. Split | `split.rs` (a property test over generated windows: weights up to 2^200, uncles, `V` from 1 to 2^63, the finder direct, in the pot or absent; exactly `K_eff + 1` outputs for 400 equal locks; the pot floor; the genesis' child) and the reference's 35 splits |
| 8. Lottery | `split.rs` (every offset of five small windows: each lock's mean within one unit, the points sum to `P_pot`, each at least `floor(P_pot / k)`; the seed order), `chain.rs` `nothing_the_miner_chooses_…` |
| 9. `K_eff` | `split.rs` `k_eff_on_either_side_…` and the reference's 39 cases |
| 10. Coinbase | `chain.rs`: blocks of 1, 2, 3, 5 and 4,096 transactions; `lock_time = mh(S)`; 431 and 11,183 WU |
| 11. Trimming | `split.rs`, and the reference's 8 templates (the count byte at 253 transactions, the 4,096 cap) |
| 12. No consensus change | `regtest.rs`: 100 shares on a regtest node, then a share that is a block with 65 outputs, connected as the tip by the node's chainstate (`Chainstate::process_block`, which `submitblock` runs); the same block passes `check_block` and `check_block_contextual` under main's parameters with main's `bits` (proof of work and difficulty aside), weighs under 800,000 WU, and its finder's output is refused one block before maturity and spent at maturity |

**The independent reference.** `scripts/vectors/p2pool_ref.py` was written from this document alone, before the
Rust code, using only the chain's own references (`spec_ref.py`, `consensus_ref.py`). It writes
`testdata/p2pool/p2pool.json`, which the Rust tests read; `--check` recomputes it and also takes the lottery over
every offset of twelve small windows. The two agreed on every vector at the first comparison.

**Rules Stage 1 made exact**, each written where it belongs, with its test:

1. The ceiling applies at every height, the first share's included (§5.3). `rules.rs` `rule_1_…`
2. A share ends with its branches, and nothing in it says how many transactions its block has (§5.1; Stage 1 had a second
   form that did). `rules.rs` `rule_2_…`
3. Within §7.1's step 4 the header's own checks against the main parent come first, and the clock limit is
   checked after step 5 (§7.1). `rules.rs` `rules_3_and_4_…`: a share with every defect at once, taken away one
   by one, fails each check in its turn.
4. Which failures make an id known invalid, so that a damaged copy cannot get a valid share refused, and how many
   such ids are remembered (§7.1). `rules.rs` `rules_3_and_4_…`, `chain.rs` `mutated_branches_…`, `hostile.rs`.
5. `M` is computed in signed integers before `max(1, …)` (§6.2 already says "never below 1"; the oldest share's
   main parent can be later than the parent's). `rules.rs` `rule_5_…`, `split.rs` `k_eff_on_either_side_…`
6. The arrival policy relays a share whose main parent is exactly 10 below the best main header (§5.7: "at least
   … minus 10"). `chain.rs` `the_arrival_policy_…`

**The largest blocks** (`rules.rs`). With 65 outputs and the longest witness item, 100 bytes, the coinbase is 2,886
bytes and 11,238 WU. A block with that coinbase, its transactions filled to 800,000 WU exactly, passes
`check_block` under main's parameters, and one weight unit more trims its last transaction. The smallest transaction
weighs 257 WU, so with that coinbase main's weight ends a block at 3,068 transactions; the cap of 4,096 is reached
only where blocks are heavier (regtest), and such a block passes there.

**Hostile input and arrival order** (`hostile.rs`). Random and damaged bytes never panic, and what decodes encodes back
to the same bytes; damaged copies of a share, offered before it, fail at each of steps 3 to 7 of §7.1 and never
get it refused or take its place; the memory of invalid ids keeps its bound. Every value a node derives from a tree of 300 shares with
forks and uncles is the same whatever order they arrive in, also with refused shares among them; only which of
two shares of equal work is best depends on it (§5.5).

**What Stage 2 needs that is not here:** the messages and the transport; the orphan pool (64 shares, 20 minutes)
and the fetching of missing parents, uncles and main parents; the budgets of §7.2 around step 7; the full-block
rule of §7.3 (Stage 1 accepts a share that is a block and only marks it as one); pruning the
store and resyncing after a deeper reorganisation (§5.5, §10); persistence on disk; a `MainView` over
a node's RPC and over the light client's header chain. Also the cost of step 6 of §7.1, which comes before the
budgets: the library computes the pot's seed order for every share, not once per parent, which takes 1.8 ms on a
desktop when the window holds 4,320 different locks (0.04 ms with 100), and the 256 windows it keeps take about
165 MB then, too much for a phone.

### 18.12 What Stage 2 builds and proves

Status: **built, tested, not deployed.** The share network of §7, §8 and §10 as a library; no program uses it
yet.

**The cost of step 6 of §7.1** (the last paragraph of §18.11). What a parent fixes for all its children, the direct set
and the lock each lottery point falls on, is now computed once per parent and kept for the last 64 parents (at most
`2 × K_eff` locks each); the store keeps 4 computed windows instead of 256 and adds any other up again from its
shares. Every result is the same: the vectors and the tests of arrival order are unchanged. Measured with 4,320
different locks in the window (`tests/cost.rs`, release build, one desktop core, a node that only receives):

| | Stage 1 | Stage 2 |
|---|---|---|
| Resident memory of the process with one full window (4,320 shares and a sibling of each) | 185 MiB | 27 MiB |
| `accept`, the first share on a parent | 1.98 ms | 1.97 ms |
| `accept`, any other share on that parent (a late uncle, a forged share, a share asked for again) | 1.83 ms | 0.03 ms |
| The window of a parent far from any kept one | 2.2 ms | 2.2 ms |

The first share on a parent still pays for sorting the pot once: the order depends on the parent's id. A peer that
sends shares on many different old parents makes the node pay for a window and a sort each time, about 4 ms, less than
the hash that follows, and only while its budget would pay for that hash (§7.2).

**The main chain** (step 2). The share chain asks two questions of a main chain: "what is this block's place"
(`MainView`, Stage 1) and what a node can do (`MainChain`: the tip, a block, a template, taking a block). `RpcMain`
answers both over a node's RPC and is a module of its own, so that a light client can answer them in Stage 4. A node
is asked about a block by hash, never by height alone, and an answer put together from several calls is thrown away
if the active chain changed between them: a wrong key would make a valid share look like a failed proof of work.
A block the node *cannot judge yet* (its time is ahead of the node's clock, or its proof of work could not be
checked) is not a refused block.

**The connection** (step 3). The v2 transport of `ltr-p2p` with the chain id's first four bytes as magic. Its limits
follow [P2P-11] in kind, not in every number:

- Ten seconds for the key exchange; at most 512 connections are in it at once, four of them from one host (an IPv4
  address or an IPv6 /64). They cost 2.4 MiB together, measured with both ends in one process, and an open file each. A
  node that takes connections therefore raises its process's limit to 704 when it starts, or as far as the system lets
  it; macOS begins with 256. Where fewer than 704 files may be open there are fewer places, 32 at least: 128 files are left
  for everything else.
  When all places are taken, the next connection is accepted all the same and one of the others
  ends: any one of those of the host with the most, in the network group with the most. An honest one is therefore never
  chosen while a group has two or more. The table shows how many honest setups of 0.1 and 0.4 s succeed while hosts
  of as many groups open connections and say nothing, with 32 places (a model of 400 setups each):

  | Hosts, connections a second together | Refuse the new one | End the oldest | End any of the host with the most |
  |---|---|---|---|
  | 8, 400 | 0 % / 0 % | 25 % / 0 % | 100 % / 100 % |
  | 32, 100 | 0 % / 0 % | 100 % / 9 % | 93 % / 81 % |
  | 32, 400 | 0 % / 0 % | 9 % / 0 % | 81 % / 55 % |
  | 500, 100 | 0 % / 0 % | 100 % / 9 % | 74 % / 30 % |
  | 500, 400 | 0 % / 0 % | 9 % / 0 % | 30 % / 0 % |

  With 512 places, fewer than 129 hosts cannot fill them, and 512 different groups are needed before an honest setup is
  one of those with the most. At 400 connections a second it then succeeds in 92 % / 73 % of the cases.
- A packet that has begun must move every 60 seconds. Its size is checked before its body is read; the body is read when
  the peer has room for it, and memory is set aside as it arrives. An outbound peer has room for 8 MiB not handled yet,
  an inbound one for 1 MiB, a sixty-fourth of what all of them may have, so that none can use up another's.
- A peer's messages, pushed shares included, count against 100 a second (2,000 at once); beyond that the connection
  ends, without a score. The shares of an answer do not count: their number was agreed on. Five pushed shares a second
  (100 at once) are looked at, and the rest are only noted as something the peer has.
- **Answers to all peers together** take at most 1 MiB a second (16 MiB at once). The next message goes to the host that
  was given the fewest bytes, and among its connections to the one that was; a host that comes new, or comes back, begins
  where the one served last stood. A block is read for a peer only when the one before it has been counted. New shares
  and blocks go out at once and count towards the limit, not towards the turns. A host that was given nothing for ten
  seconds comes first, for one message that is no block: a round of blocks for 60 hosts takes 43 seconds, longer than a
  joiner waits. Beside 60 hosts that ask for blocks of 760 KB all the time a node joins in about two and a half minutes.
- A packet damaged on the way ends the connection and nothing else, as at a Lataris node. A packet that arrives whole
  and cannot be decoded scores 100 ([P2P-10]).

**The messages** (step 4). §8.2 as it now stands; 66 vectors, of which the refusals are the larger part, are written
by the Python reference and read by the Rust code, and the other way round.

**Sync and relay** (step 5; `net/engine.rs`). The rules live in a state machine without sockets and without a clock: it
is told what happened and when, and says what to do. `net/driver.rs` gives it both.

- **Asking.** A peer that has shown a share this node lacks is asked for the chain that ends in it. One request a
  peer at a time; the same share, or one that another peer's answer will bring anyway, is asked of a second peer
  after 10 seconds. An outbound peer does not wait for what an inbound one says it will send. More than 100 shares
  behind, a node asks one peer at a time, an outbound one if it has one: the budget of an inbound peer is one hash a
  second. A peer that has sent nothing for three seconds keeps nobody from being asked, for shares or for a whole chain;
  it may still answer, and is cut after 30. Seven silent peers that claim a height, and an honest one known 15 seconds
  later, therefore hold a node that joins up for 8 seconds and not for three minutes. Finding the honest one stays: when 40
  such addresses are in the book beside one honest one, they take all eight outbound places until they are cut, and it
  took 274 seconds.
- **Waiting.** A share that lacks its parent, an uncle, its main parent or enough time waits: at most 64 in all and
  16 from one peer, 20 minutes each. When all places are taken, the peer with the most gives one up, an inbound one
  first. Only its header makes a share's id, so a copy with anything else changed has the same one. While both wait
  they are told apart by comparing them whole, so the copy does not keep the good one out; it takes a place like any
  other share. A ban drops what the banned peer left waiting, so 16 forged shares on a parent that comes later cost
  one hash, not 16.
- **Main parents.** Looking one up takes several calls to the node, and a made-up one costs nothing. Found blocks have a
  line to the node of their own and wait for no question. Peers' questions for main headers take 32 calls at most; they
  wait in the same turns as other answers and one is put to the node at a time. At most eight lookups for inbound peers' shares are under way at once; an outbound
  peer's share is looked up at once. What the node does not have, the peer is asked for (§8.2; `net/engine/branches.rs`),
  at most 16 blocks at a time; an answer that needs one waits where it is. An inbound host has two of these places, and an
  outbound peer's question takes an inbound one's when there is no other. One peer has half a minute to give the headers
  of a branch, and a search goes on for three minutes at most before it rests.
- **Passing on.** A share that is new (its time at most two minutes old) and passes §5.7's policy is pushed to every
  peer that lacks it. An older one came out of a sync: its peers hear of the last one, once, when the sync is done.
- **Mining.** The share to mine on is the best one (`Engine::mine_on`); for a while after joining there is none (§8.6). A share that arrived with a main parent too old
  for §5.7's policy makes its parent the candidate, not itself, until another is built on it.
- **An answer over many main blocks.** While a share of an answer is held for its block (below), the rest of the answer
  waits where it is: it is neither dropped nor asked for again. When an answer has ended and the peer's chain is still
  higher than this node's, it is asked for the rest, whether it has shown a share since or not. A peer that claims a
  height and has nothing behind it is asked for it once.
- **Giving up.** A peer that is asked and sends nothing for 30 seconds, or whose answers bring nothing three times in a
  row, is disconnected without a score. A `shares` nobody asked for scores 20, a message out of order in the
  handshake 10; what cannot be decoded and an invalid share score 100. The descendants of an invalid share score
  nothing.

**The full-block rule** (step 7). A share that is a main block is *held*: it has no weight, no share on it is
accepted and nobody hears of it. The node looks for the block at its own Lataris node, where it may be public
already, and asks the sender for it if it is not there; it does so again every 10 seconds, asking another peer each
time. At most 64 shares are held. Once the block is here and passes §7.3's checks, the share counts and the block is
handed in. If the node cannot judge the block yet, or cannot be asked, it is handed in again every 10 seconds for 20
minutes.

**The store** (step 8; `disk.rs`). One file: a record for each share, in the order of arrival, with a check over its
content and its place. A record holds what was derived from the share too (cumulative work, credits), since what it was
derived from may have been dropped. Main headers that came from peers have a file of their own beside it, 4,096 and up
to 256 more (522 KB): the node's own Lataris node may never have them, and without them it could neither serve nor load
again the shares that name them. The oldest are given up first, but not one that a share in the store names, nor one
that such a one comes after: where the main chain's targets are easy, as on a test network, anybody can make thousands
of others. If the shares need more than 4,096, they are kept too, up to four times as many. They are checked again after
a start, proof of work included, before they are used or given away. An old one can need a RandomX key that the pool has
left behind, and the engine makes a cache for a key it does not expect once in ten seconds at most. So a node that starts
asks its Lataris node for the main parent of its best share first: the key that goes with it is expected from then on.
Shares more than three windows and five heights below the best one are dropped
every minute, on every branch. Opening the file computes no hash. New
shares are written and flushed every second; the file is written anew beside the old one, flushed and renamed, when
more than half of it is no longer needed. After a failed write the chain goes on in memory, the failure is reported,
and the whole file is written anew a minute later. A share whose parent's window is no longer complete is *too old*:
not checked, not invalid, no score.

**What was proved, and where** (`crates/ltr-p2pool/tests`). `net_sync.rs` and `net_hostile.rs` run whole networks in one
thread on a virtual clock, with 20 to 200 ms (in one test 50 to 1,500 ms) between nodes and 5 % loss; `net_tcp.rs`
runs the driver on loopback sockets, `main_rpc.rs` two share nodes beside two real nodes.

| Point | Test |
|---|---|
| Nodes converge | `net_sync.rs`: seven nodes that each know one other end on one chain with every share, and a share beside it is named as an uncle wherever §5.4 allows it (below); a node 1,300 shares behind catches up and receives fewer than 1,400, three that join at once and serve each other at most 2,600 each; one that was cut off comes back |
| Catching up over many main blocks fetches each share once | `net_sync.rs`: a chain of 901 shares, one in six a main block, growing meanwhile; ten blocks that only the peer has; a peer that shows nothing, and one that claims a height it does not have |
| A withheld main-target share has no weight until its block is public | `net_hostile.rs`: the share is held and passed on to nobody; when the block appears in the main chain, it counts at every node. A wrong block costs its sender the connection and the share nothing |
| A main block that lost its race stops nobody | `net_main.rs`: nodes that never saw it, one that joins later through a node that learned of it from a peer, a branch of forty, a share's block on two lost ones; wrong headers of five kinds, a branch without a beginning. Headers from peers outlast a restart, a changed one in the file is found, and an old one does not keep the node from the pool's next shares. `main_rpc.rs`: a branch of 45 headers, across key changes and the end of the launch period, worked out as the node that has it does |
| What one node's main chain says changes no share chain | `net_main.rs`: nodes whose main chains refuse, store and take one block keep one share chain; a block that breaks a rule of its own makes its share invalid everywhere; a miner's own block is handed in before its share is checked; a pause of the pool and a share late for some nodes only |
| A flood of forged shares stays within the budget while honest shares from outbound peers arrive | `net_hostile.rs`: 300 inbound addresses in 300 groups, 60 addresses in one group, 40 hostile outbound peers beside one honest; shares from the honest outbound peer arrive within 0.5 s of virtual time throughout |
| Inbound miners get their shares in during such a flood | `net_hostile.rs`: 96 addresses in eight groups that push without end; the first share of a miner nobody knows waits four seconds at most, later ones half a second; a miner in a group that sent a forged share waits for one of each other group that did |
| Damaged copies, stale main parents, orphan floods, silent peers, an eclipse by inbound peers | `net_hostile.rs`, `net_sync.rs`, one test each |
| What peers can make a node send, keep and read is bounded | `net_limits.rs`, `net_tcp.rs`, `messages.rs`: pushed shares and pings beyond the message limit; questions for shares and for blocks at a limited rate; one peer, and forty, that read nothing; blocks and lists of transactions that are not kept, in an answer that waits either; six peers that ask for everything without end; six silent connections from one host; five peers that begin a message of the largest size and stop; a damaged packet |
| What one peer takes is not missing to another | `net_shared.rs`: twenty peers that name made-up main blocks beside a share on a real one that was lost; a block that a silent peer had named for minutes; two questions to one peer at once; ten hosts, and thirty connections of one, that ask for large blocks without end beside a node that joins; seven outbound peers that claim a height and are silent. `net_tcp.rs`: 32 silent connections from eight hosts; a found block while a question about headers hangs |
| What a hostile peer can make a node do for nothing is bounded | `net_hostile.rs`: a hundred forged shares on a hundred old parents make it sort five at most; four hundred made-up main parents, eight lookups at once |
| Main blocks whose share never came are counted | `net_hostile.rs` |
| Blocks travel with their shares and every node hands them in | `main_rpc.rs`: two Lataris nodes that do not know each other follow one chain through the share network alone |
| A crash, a damaged byte or a full disk leaves a store that opens, with the weights it had | `disk.rs`: the file cut at every byte of its head and its end and at many between; a changed byte at every 13th place; a disk that fills up at every 61st byte |
| Three windows give the results of the whole chain | `disk.rs`: payouts, `K_eff`, share target and best share, after every 15 shares |

**A share no uncle rule reaches.** When a side branch grows to two shares, the second one's parent is not an ancestor
of the best chain, so rule 3 of §5.4 keeps it from being named, and its work is neither counted nor paid. In 285 runs
of the convergence test (up to 1.5 s a hop, 5 % loss) this met 4 of about 34,500 shares. The rule is unchanged.

**Joining, and which of two chains to follow** (§5.5, §8.6; `fork.rs`, `chain/join.rs`, `net/engine/joining.rs`). The
tests of `net_fork.rs` run on a chain with a window of 36 shares, twelve main blocks:

| Case | What the test shows |
|---|---|
| A pause of one and a half windows, a private chain with a third of the pool's rate | Running nodes stay: at the end of the pause, after each of the next four shares, and a window later. Nothing of the private chain is hashed |
| A chain with three times the work | The node goes over once, and hashes each share it keeps once. Its file then holds the new chain alone, and it can serve it to the next node |
| Joining after a pause of one window, the private chain shown first or second | The node ends on the pool's chain and does not leave it |
| A node away for two main blocks less than two windows, and for five windows | It goes on with its own chain, which the pool's extends; it goes over |
| A restart in the middle of a pause | The node still knows what its chain was worth and stays. The same through the program's own files in `net_tcp.rs` |
| Two parts of a pool, 1 : 1 and 2 : 1, that did not see each other for five windows | One chain again; no node changes more than twice |
| Two chains of equal worth | Each node keeps its own; one share more decides for both |
| A main tip that is hours old; work on main blocks that are not on the active main chain | Nothing is decided; it counts for nothing |
| All but the newest shares forged; the pool's own headers with other share data; a main block whose block nobody gives | A few hashes and the peer is discouraged; found by the coinbases, the peer is discouraged; not taken, no score |
| A peer that gives its chain by drops; one that offers the same poor chain every second | Cut after a minute, and the next peer is asked; loaded three times in 39 minutes |
| Joining a pool that has rested for more than two windows | Its chain is taken, though nothing of it counts any more: an empty chain gives way to any |
| Which nodes may mine | A joined node only after three groups or two quiet minutes; the first node of a pool after two minutes |

### 18.13 Which of two chains without a common share in store

The question of §5.5 for a chain that starts deeper than the store: `experiments.py forkstart`, in which a chain is its
work at each main height and a window is 720 main blocks. The pool runs for five windows, stops, and starts again with the
rate it had. A private chain was made all the time at a steady rate. The table gives the part of the pool's rate it needs
to take a node over (mean of six runs). What counts is the first column, the lowest in the 24 hours after the pause: a
private chain is shown when it needs least.

| Pause | Where the comparison starts | Lowest of the next 24 h | At its end | After the pool's next share | 1 h later | 6 h later |
|---|---|---|---|---|---|---|
| 6 h | the last window alone (the first proposal) | **49 %** | 50 % | 50 % | 50 % | 51 % |
| 6 h | from a window below the older best share | **49 %** | 67 % | 50 % | 50 % | 51 % |
| 6 h | **as built: a node that ran through it** | **75 %** | 75 % | 75 % | 76 % | 76 % |
| 6 h | **as built: a node that joins or was away** | **75 %** | 75 % | 75 % | 76 % | 76 % |
| 12 h | the last window alone (the first proposal) | **0** | 0 | 0 | 8.5 % | 51 % |
| 12 h | from a window below the older best share | **1.4 %** | 50 % | 0 | 8.5 % | 51 % |
| 12 h | **as built: a node that ran through it** | **50 %** | 50 % | 50 % | 50 % | 51 % |
| 12 h | **as built: a node that joins or was away** | **50 %** | 50 % | 50 % | 50 % | 51 % |
| 18 h | the last window alone (the first proposal) | **0** | 0 | 0 | 8.4 % | 49 % |
| 18 h | from a window below the older best share | **1.4 %** | 40 % | 0 | 8.4 % | 49 % |
| 18 h | **as built: a node that ran through it** | **35 %** | 40 % | 40 % | 39 % | 49 % |
| 18 h | **as built: a node that joins or was away** | **25 %** | 25 % | 25 % | 25 % | 49 % |
| 24 h | the last window alone (the first proposal) | **0** | 0 | 0 | 8.4 % | 50 % |
| 24 h | from a window below the older best share | **1.4 %** | 33 % | 0 | 8.4 % | 50 % |
| 24 h | **as built: a node that ran through it** | **30 %** | 33 % | 33 % | 32 % | 50 % |
| 24 h | **as built: a node that joins or was away** | **0** | 0 | 0 | 8.4 % | 50 % |
| 48 h | the last window alone (the first proposal) | **0** | 0 | 0 | 8.3 % | 50 % |
| 48 h | from a window below the older best share | **1.4 %** | 20 % | 0 | 8.3 % | 50 % |
| 48 h | **as built: a node that ran through it** | **19 %** | 20 % | 20 % | 20 % | 50 % |
| 48 h | **as built: a node that joins or was away** | **0** | 0 | 0 | 8.3 % | 50 % |

- **The last window alone** gives the node to any private chain at the end of a pause of a window.
- **A start that depends on the older of the two best shares** repairs that only until the pool finds its next share: the
  older best share is then as new as the other, and the comparison is the first one again. It also depends on the pair, and
  three chains can then lead a node round without end: 808 of 200,000 random sets of three do.
- **As built,** a chain is worth one number at a main height, whatever it is compared with, and a node changes only to a
  strictly higher one, so it cannot come back: 0 of the 200,000 sets. What a running node remembers of its
  chain is what a pause cannot take away. A stretch of the past counts by the time since it began, so a pool that has gone
  for good gives way in the end.

*What an attacker can choose.* An old main parent, instead of the newest one, moves a share's work back: a chain with
40 % of the pool's rate is worth 0.40 of the pool's at the newest main block, 0.20 at one 720 blocks old and nothing at
one 1,440 blocks old. A time set back within the rules changes the share target and with it the work claimed, not what a
hash is worth on average.

*A pool that never stops.* The most a private chain beside it was worth at any time in 60 days, the pool's chain = 1, by
its part of the whole rate: 5 %: 0.06, 10 %: 0.12, 20 %: 0.26, 30 %: 0.45, 40 %: 0.71, 45 %: 0.86, 50 %: 1.06. With 45 %
or less it took no node over.

*Two parts of a pool* that did not see each other for 26 hours, by what is left of the rate they had together (60 runs):

| Parts | Rate left | One chain again after (median) | Worst | Changes of one node, at most |
|---|---|---|---|---|
| 50 : 50 | 100 % | 0.2 h | 0.3 h | 2 |
| 55 : 45 | 100 % | 0.2 h | 0.2 h | 1 |
| 70 : 30 | 100 % | 0.2 h | 0.2 h | 1 |
| 50 : 50 | 80 % | 0.2 h | 0.3 h | 2 |
| 50 : 50 | 60 % | 1.4 h | 2.8 h | 2 |
| 50 : 50 | 40 % | 21.2 h | 23.3 h | 2 |
| 50 : 50 | 20 % | 80.2 h | 84.8 h | 2 |

*A node that was away* for more than two windows remembers nothing and is a joining node; one that was away for less
finds its best share in the pool's chain, and no comparison is made. Whether it was away is what the node itself wrote
down: the last main height it followed.

### 18.14 A gap in the shares

`experiments.py pause`: one line of shares without latency, far above the floor where no rate is given. Up to this step the schedule was absolute
from the first share on: after a pause the chain made up the shares it had missed, at a very low weight, and within about
an hour they had pushed the work from before the pause out of the window. The question was how much of a gap to count.

*The whole pool stops and comes back.* The pay of the 12 hours before the pause, and what the first hour after it gets for
the same work (1 = the usual):

| Pause | Everything counts (before) | 10 min | **30 min, one half-life (built)** | 60 min |
|---|---|---|---|---|
| 1 h | 96 %, 1.05 | 99 %, 1.01 | 98 %, 1.02 | 96 %, 1.05 |
| 6 h | 75 %, 1.58 | 99 %, 1.01 | 98 %, 1.02 | 96 %, 1.05 |
| 12 h | 53 %, 3.14 | 99 %, 1.01 | 98 %, 1.02 | 96 %, 1.05 |
| 24 h | 50 %, 3.46 | 99 %, 1.01 | 98 %, 1.02 | 96 %, 1.05 |

*The other side: a pool that comes back with a part of its rate for good.* Hours until the first share, the second, and
shares 30 s apart (median of 300 runs). The first share has the old target under every rule:

| Rate left, after a pause of | Everything counts (before) | 10 min | **30 min (built)** | 60 min |
|---|---|---|---|---|
| 10 %, none | 0.02, 0.05, 1.09 | 0.02, 0.05, 1.09 | 0.02, 0.05, 1.09 | 0.02, 0.05, 1.09 |
| 10 %, 12 h | 0.02, 0.02, 0.02 | 0.02, 0.05, 0.93 | 0.02, 0.03, 0.53 | 0.02, 0.02, 0.08 |
| 2 %, none | 0.10, 0.22, 2.30 | 0.10, 0.22, 2.44 | 0.10, 0.22, 2.31 | 0.10, 0.22, 2.30 |
| 2 %, 12 h | 0.10, 0.10, 0.10 | 0.10, 0.22, 2.35 | 0.10, 0.18, 1.90 | 0.10, 0.14, 1.37 |
| 0.2 %, none | 1.00, 1.58, 3.96 | 1.00, 2.22, 9.41 | 1.00, 1.88, 5.37 | 1.00, 1.63, 4.42 |
| 0.2 %, 12 h | 1.00, 1.00, 1.00 | 1.00, 2.19, 9.31 | 1.00, 1.85, 5.16 | 1.00, 1.44, 4.06 |

That is the price: a pause no longer helps a pool that has shrunk meanwhile, and it settles about as slowly as one
that shrinks without a pause. Every gap of one half-life or more still halves the work of the share after the next, so no
loss of rate, however large, stops the pool.

*Header times.* The clock is the latest time so far. With the last share's own time as the clock, as in the first proposal
for this rule, skipped hours can be held against an old time and the same hour can be skipped twice:

| Case | Everything counts (before) | **30 min, latest time (built)** | 30 min, the last share's own time |
|---|---|---|---|
| The second share after a pause of 12 h says a time from before it: the next share takes | 10 s | 5 s | 3 years |
| 60 % of the pool say the oldest time allowed, the pool at 2 % of its first rate: a share every | 10.2 s | 10.2 s | 20,571 s |
| 90 % do, the pool at its full rate | 313 s | 10.0 s | 1,854 s |
| 90 % do, the pool at 2 % | 1,046 s | 10.5 s | 13,936 s |

A gap can be hidden, by times that go up in steps of one half-life; that takes most of the first shares after the
pause. The pay of the work before a pause of 12 hours, by the part of the rate that tries (mean of 12 runs): 10 %: 98 %,
30 %: 98 %, 60 %: 95 %, 90 %: 78 %; with 60 minutes 96, 95, 89 and 67 %; without the rule 53 %.

*A party that comes and goes* gains nothing by the rule: with half, 90 % or 99 % of the rate, for 1 to 12 hours at a time,
its pay for the same work and the rest's differ by at most 0.01 from what they were (90 %, 6 hours on and 12 off: 0.93 for the
party, 1.22 for those who stay).

*A pool that was too weak for the floor, and then stronger.* The shares of the first day after (8,640 are usual), the
shortest time in which a window then comes (720 minutes are usual), and the time until shares are 9 s apart:

| Rate before, for how long, rate after | The schedule falls behind without limit (before) | **As far as the floor needs (built)** |
|---|---|---|
| 2 kH/s, 12 hours, 100 kH/s | 12,348, 110 min, 2.2 h | 9,348, 602 min, 1.6 h |
| 2 kH/s, 7 days, 100 kH/s | 51,370, 47 min, 9.8 h | 9,348, 602 min, 1.6 h |
| 2 kH/s, 21 days, 100 kH/s | 131,833, 47 min, 26.2 h | 9,348, 602 min, 1.6 h |
| 2 kH/s, 21 days, 1 MH/s | 136,014, 5 min, 4.0 h | 9,946, 502 min, 1.7 h |

*A party that is back a little before the pool.* The whole pool stops for 12 hours, and a party mines alone at the end of
them, with header times in steps of one half-life, none of which is skipped. The 23 steps cost it the work of two or three
usual shares. The pay of the 12 hours before, of the party's own work, and of the first hour after:

| The party | The schedule | A pool of 10 MH/s | 1 MH/s | 100 kH/s |
|---|---|---|---|---|
| 1 % of the rate, one hour | falls behind without limit (before) | 53 %, 1.34, 3.14 | 53 %, 0.67, 3.08 | 56 %, 0.29, 2.19 |
| | **as far as the floor needs (built)** | 76 %, 1.06, 1.55 | 83 %, 1.01, 1.33 | 92 %, 1.00, 1.13 |
| 10 %, ten minutes | before | 53 %, 2.14, 3.13 | 53 %, 0.98, 3.08 | 56 %, 0.31, 2.21 |
| | **built** | 77 %, 1.14, 1.50 | 84 %, 1.03, 1.30 | 91 %, 1.00, 1.13 |
| 10 %, one hour | before | 53 %, 3.14, 3.02 | 53 %, 2.65, 3.02 | 56 %, 0.60, 2.37 |
| | **built** | 74 %, 1.41, 1.62 | 81 %, 1.19, 1.39 | 88 %, 1.05, 1.21 |

What remains grows with how far the pool is above the floor, and it follows from a window counted in shares: the party
puts light shares in it, and the pool's first ones after it are light too.

*What it does not repair.* If a part of the pool mines on through the 12 hours, there is no gap. The pay of the work before,
of the first hour after, and of what was mined meanwhile: with 2 % of the rate 54 %, 2.89, 1.87; with 10 % 60 %, 2.28, 1.53;
with half 82 %, 1.36, 1.10, with and without the rule. That follows from a window counted in shares (§6.1) and not from the
schedule.

*The hard end: where main's target is easier than the one the schedule asks for.* `experiments.py ceiling`: the same line of
shares beside a main chain whose target follows its rate. Two rules act there: a chain is a day ahead of its schedule at
most, and a share at the ceiling does not move it on.

A pool's rate grows from one moment on. Hours until its last share that has to be a main block, how far the schedule was
ahead at most, and shares an hour until then (360 are usual):

| Network, the pool's part of it, its rate | Neither rule (before) | **Both (built)** |
|---|---|---|
| main, all of it, × 10 | 9.2 h, 8,572 s, 431 | 4.8 h, 6,354 s, 544 |
| main, all of it, × 30 | 31.2 h, 39,033 s, 395 | 10.2 h, 9,218 s, 748 |
| main, all of it, × 100 | 50.7 h, 84,196 s, 389 | 12.0 h, 12,351 s, 1,063 |
| main, 30 %, × 30 | 6.2 h, 10,058 s, 509 | 3.9 h, 9,238 s, 627 |
| main, 30 %, × 100 | 30.1 h, 40,763 s, 407 | 9.4 h, 12,332 s, 796 |
| main, 30 %, × 10; testnet and main's launch period, all of it or 30 %, × 10, 30, 100 | never | never, and the same in all else |

What is left is the time that main's own target needs. What a share is paid for its work changes by 0.03 at most. The
limit of a day alone changes nothing here: no pool gets that far by its rate.

A party mines its shares on main parents whose time is two hours ahead, on the testnet, and one in ten of its main blocks
to have them. Hours for which every share of the pool has to be a main block once the party is gone, how far the schedule was
ahead, and the pool's shares in the first hours after it, in an hour:

| The pool's part, the party's rate, for how long | Neither rule (before) | A day at most, alone | **Both (built)** |
|---|---|---|---|
| all of the network, 0.3 times the network's, 12 h | 3.7 h, 11,722 s, 119 | the same | 0 h, 348 s, 360 |
| all of it, as much as the network, 3 h | 15.9 h, 41,168 s, 119 | the same | 0 h, 374 s, 352 |
| all of it, as much as the network, 12 h | 63.0 h, 154,181 s, 120 | 34.8 h, 86,400 s, 120 | 0 h, 409 s, 363 |
| 30 %, as much as the network, 12 h | 43.0 h, 145,143 s, 36 | 24.8 h, 86,400 s, 36 | 0 h, 370 s, 367 |
| 10 %, half the network's, 12 h | 9.4 h, 41,104 s, 13 | the same | 0 h, 1,976 s, 217 |
| 10 %, as much as the network, 12 h | 38.9 h, 143,465 s, 12 | 22.4 h, 86,400 s, 12 | 0 h, 1,975 s, 233 |

On main the same party does nothing of the kind: two hours are a 24th of main's half-life. In main's launch period, up to height
43,200, they are two half-lives; no share had to be a main block after the party either, and the schedule was ahead by
2,213 s at most without the rules and by 1,491 s with them, or by 6,222 s with and without them where the pool is a tenth of the
network. The party's shares are no blocks of
the main chain, so while it is there it takes from the pool what a party takes that drops its blocks (§18.5), and each of its
own hashes is paid as badly as the others': 0.66 of what it would bring alone where both are as strong as the network, 0.17
where the pool has a tenth of it. Without the rules it was 0.82 and 0.34, since a window full of light shares went by faster,
but then the pool paid for days after it.

*The tables above, for a pool that is all of its network.* With both rules nothing in them gets worse, and three things get
better. A pool on the testnet that comes back after 6, 12 or 24 hours finds main's target at its easiest, and its shares had
to be main blocks for 1.2, 4.1 and 10.1 hours; now for 0.1. A pool on main that had 2 kH/s for a week and then 100 kH/s had to
find a main block with every share for 40 hours; now for 10. One that had 2 kH/s for three weeks and then 1 MH/s, for more
than three days; now for 12 hours. The pay of the work before a pause, of a party that is back early, and of the first hour
after are the same to the percent on main; on the testnet, where a pause of 12 hours makes main's blocks thousands of times
easier, the work before it gets 182 % of its usual pay instead of 196 %, and the party still next to nothing.

*Every pair of limits.* A share above height 1 is between `−A` and `D` seconds behind its schedule:

| Pair | Why they agree |
|---|---|
| `−A` and `D` | `−A ≤ 0 ≤ D`, so there is always something between them, and the order in which they are applied does not matter |
| The gap and `D` | However long a gap is, it moves the chain `G` towards `D` at most, and never beyond it |
| The gap and `−A` | A gap moves away from `−A` |
| The ceiling and `−A` | A share at the ceiling leaves a chain that is `A` ahead where it is; one that counts would move it `T` further, and the limit takes that back |
| The ceiling and `D` | A share at the ceiling moves nothing towards `D`; only the clock does. Where main's target is easier than the floor all shares are at the ceiling, and the chain stays at `D`, at the floor |
| The ceiling and the gap | They are added up: one counts a share, the other time |

The limits are the same for everybody who sees the share, also for one who sees it alone: what a parent within the limits
gives is within its own (`rules.rs`, `no_two_limits_of_the_schedule_contradict_each_other`, at both limits and between them, at
the first and the last times there are, with a gap at each edge). No height is among them. A share used to carry the time at which
its schedule started, from which the same number followed: the targets of 120,000 shares of 600 generated chains are the same
to the bit under both. Of an older header time than the latest one nothing depends but the median
(§5.6).

### 18.15 What Stage 3 builds, part one: the jobs and `ltr-miner --p2pool`

Status: **built and tested on regtest; offered on the test network and regtest, refused on main.** `docs/P2POOL.md` is the
miner's guide.

**A job** (`job.rs`, `net/jobs.rs`) is one header with two targets. Its parts:

- *From the Lataris node:* a template by long poll on a thread of its own. Before one is asked for, and again when it has
  come, since it may have waited for a minute, the node must be fit to build on. It is not while it lacks more than two
  blocks whose headers it has, while its best block is older than 20 block times, while it says that it is in its first
  download, or, except on regtest, while it has no peer. The first two pass when nothing has moved for two minutes:
  otherwise a chain that stands still, or a header whose block nobody has, would stop every miner for good.
  The node must be one of this network: its first block is asked for before the first template and each time it was away.
  A template is refused if it is for another network, if its target or RandomX key are not those that follow from its
  parent's header, or if it does not pay the subsidy and the fees of its transactions to the unit. Whether the node still
  answers cannot be seen from a template that is held back for a minute, so a second thread asks it for its newest block
  every five seconds, and a node that has answered none of these for 20 seconds counts as away.
- *From the share chain:* the best share the node may build on (`Engine::mine_on`), the uncles it can name, the split, and
  how many of the template's transactions fit beside the coinbase. A transaction left out takes its fee with it, so the
  split is computed again until both agree.
- *From the miner's thread:* its extranonce, 18 bytes: 8 drawn at the start of the program, 2 for the thread, 8 that
  count. The path of the coinbase to the two roots is the job's, so a thread needs neither the chain nor the template.

The job is compared with what there is now when the best share changes, when a template comes and once a second. It is
replaced in one move, and the threads look at that between two batches of hashes (64 in fast mode, 8 in light mode, about
a tenth of a second). What is found on an old job is handed in all the same: it may be named as an uncle. **A share that
is a main block goes to the Lataris node first**, on a thread that does nothing else, before the share chain's node
computes or writes anything.

**Beside the miner** (`bins/ltr-miner/src/p2pool.rs`). The node of the share chain runs in the miner's process. Its
directory is locked for one program. RandomX is there once: the node hashes with the miner's dataset, on a virtual machine
of its own, and with the miner's cache in light mode; for another key it makes a cache of its own, which goes when nobody
has used it for five minutes. A run ends within eight and a half seconds whatever hangs. Whether this kind of mining is
offered on a network is decided in one function, `share_chain`, which a test holds.

**Measured** (a laptop with an AMD Ryzen 5 5600H, Linux, release build, a regtest node in another process; on regtest every share is a
main block, so checking one includes its whole block):

| | Fast mode, 6 threads | Light mode, 2 threads |
|---|---|---|
| Resident memory, solo mining | 2,098 MiB; 2,341 for the seconds in which the dataset is made | 266 MiB |
| `--p2pool` | 2,103 to 2,109 MiB; 2,343 | 271 MiB |
| `--p2pool` with a hasher of its own for the share chain's node (not built) | 2,360 MiB | 528 MiB |
| `--p2pool` beside a miner whose shares are under another key too | 2,625 MiB; 2,864 | 550 MiB; 805 when a third key follows within minutes, as on regtest only |
| Processor time of the share chain's node for each share | 4.9 ms (31 ms with a hasher of its own); 6.5 ms with shares of others | 24 ms with shares of others |
| From the start of the program to the first share, on regtest | 5.2 s, of which the dataset takes 5.1 | 0.4 to 0.8 s |

At a share every ten seconds, checking takes 0.07 % of one core in fast mode and 0.24 % in light mode. With 12,965 heights
in store, 4,320 different locks in the window and a second share on every parent, a job on a new best share takes 2.0 ms,
the next one on the same share 0.05 ms, and finding the uncles it can name, once a second, 0.14 ms. When the Lataris node
goes away, the threads have no work after 20 to 35 ms; when it is back, after a second or a minute, they have found a share
that it takes within 1.1 s. An hour's absence was not waited for: the test runs the same rules on a clock of its own.

**What was proved, and where.**

| Point | Test |
|---|---|
| A job's share and block are the ones the chain itself builds (§5.2), at most as heavy as allowed, and claim no fee of a transaction left out | `jobs.rs`: up to a hundred payees and forty transactions; 40 templates of every weight between |
| A new best share, uncle, template or main block replaces the job at once, and nothing else does | `jobs.rs` |
| A block is with the main chain before the node looks at its share | `jobs.rs`: while the node is held up |
| Without a node that is fit, or below the share chain's start, there is no job, and it comes back by itself | `jobs.rs`, `net/jobs.rs`: a node that is away, that lacks blocks, that was off for an hour, a chain that stands still |
| A node that hangs is noticed, and one that holds back a template is not taken for one | `jobs.rs` |
| A node of another network, and a template with another target, key or value, give no work | `main_rpc.rs` |
| A clock that is off, shares that do not count | `net_signs.rs`, on a clock of its own |
| Shares and a block beside a real node; the block's coinbase pays the window, worked out by hand | `main_rpc.rs`; with RandomX and the program itself, `bins/ltr-miner/tests/p2pool.rs` |
| Main is refused, and an address of another network, before a file is written | `bins/ltr-miner/tests/p2pool.rs` |
| A restart goes on from the last share; a second program is refused; SIGTERM ends it, also while the node never answers | `bins/ltr-miner/tests/p2pool.rs` |
| Two miners pay each other in one block | `bins/ltr-miner/tests/p2pool.rs` |

**Figures** (§13, `chain/figures.rs`, `bins/ltr-miner/src/p2pool/status.rs`). Every five seconds the miner asks its node for
the window of the best share, its own part of it and the pool's rate in the last hour, and writes them with what the run
found to `status.json`; every thirty seconds the log has a line of the same. What is only likely is called expected: a
miner's part of the next block, and the time a block takes at the pool's rate. `docs/P2POOL.md` §5 has the fields.

**Signs that shares are lost** (`net/engine/own_clock.rs`, `net/engine/own_shares.rs`,
`bins/ltr-miner/src/p2pool/notices.rs`). A share that comes too late breaks no rule, so nothing in the rules tells its miner.
The miner is told of four things, in the log when each begins and ends, and in `status.json`. None of them stops the miner.

- *The clock.* Peers send their time with `version`. The node compares the clocks of the peers it chose with its own, and
  says so when the median is more than 30 seconds off, with how many of them say it. Inbound peers are not asked, since one
  computer can be any number of them. After a sleep, in which the steady clock may have stood still, what the peers said
  is forgotten; new connections bring it again. Measured with four nodes and 500 shares: up to 60 seconds off nothing is
  lost; at 75 a third of the shares count only as uncles, if at all; at 120 three quarters and more are lost, whether the
  clock is ahead or behind.
- *The own shares of the last hour:* how many are on the best chain, how many it names as uncles, and how many are
  neither. This shows whatever the cause is. The miner is warned above a quarter of at least 20.
- *No peer* for two minutes, or the last one gone.
- *Light mode* where the miner decides the mode itself. It decides again with every RandomX key, once the old dataset is
  freed.

**The rehearsal** (`scripts/p2pool_rehearsal.py`; `docs/TESTING.md`, "Pool rehearsal", has its steps). The programs
themselves on regtest: three nodes, three miners and a wallet service, with 10 to 60 ms between any two sites. In one run
of four and a half minutes, 160 blocks of the pool and 100 of somebody else: every coinbase paid the subsidy and the fees
to the unit and nobody but the three; payouts were spent once they were 100 blocks deep, and their fees paid out again; at
the end the wallet held what the coinbases had paid and it had not spent, to the unit. In numbers:

| | |
|---|---|
| Two sides that were apart for 12 blocks and more agree again after the link is back | 2.9 s |
| Shares lost when a miner is killed at any moment, four times | 0, 1, 0 and 0 |
| From the start of a miner that was stopped or killed to its next block, at a block every two to three seconds for the pool | 5.6 to 11 s, read from a status that is written every 5 s |
| A miner that lost its share chain has loaded it from the others, on one thread in light mode, and only then finds shares | 279 shares in 36 s, most of it waiting for RandomX keys: regtest has another one every 64 blocks, and the engine makes one that it does not expect in ten seconds at most |
| A miner whose only network stands still, with a share a day ahead in its file, waits before it goes on without that share | 130 s |

It found four things. A miner on regtest did not wait for the chain of the peers it was given: it mined on the part that it
had, 86 shares of 227. That wait was left out for a miner without peers, and now is for that one alone. The amount
expected of the next block was missing from the status for a moment after a find. And two blocks of the pool often have
the same main parent when blocks come this fast: after a find the miner goes on with the next share at once, and for the
some tens of milliseconds until its node has taken the block, that is on the main parent before. The second counts as a
share like any other. And a miner that started again often stood still for ten seconds: it checked a main header
from its file under a key from long ago first, and had to wait for the cache of the key that the next share needed (§18.12).

*A chain of full length* was not loaded with the programs. On regtest every share is a block, and a chain's times allow six
blocks a second for long at most (§5.6: later than the median of eleven), so 13,000 shares take 36 minutes to make, under
200 keys instead of the two or three of the test network, each of which costs whoever joins ten seconds. The three to four
minutes of `docs/P2POOL.md` §3 are 13,000 times the 15 ms of one hash in light mode.

**Not yet:** Prometheus metrics (§13), the endpoint of §8.5, a list of nodes to begin with (§8.3), a share chain on the
test network.
