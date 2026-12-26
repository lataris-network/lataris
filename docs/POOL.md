# Lataris pool protocol v2, and the reference pool `ltr-pool`

Status: **draft**. Version 2 of the protocol is
what `bins/ltr-pool` (the pool) and `ltr-miner --pool` (a miner) implement today; it may still change
with a later version. Mining in general (solo and pool) is in `docs/MINING.md`.

**Version 2** carries the RandomX-LTR keys ([POW-2], ADR 0022): every `notify` names the key the job is
hashed under (`seed_hash`) and, once its block exists, the next epoch's (`next_seed_hash`), so a miner
can prepare the next dataset early. A miner asks for version 2 in `subscribe`; a miner that does not
(a version 1 miner, which would hash SHA-256d) is refused with error 30.

The Lataris header is 120 bytes with a 64-bit time and a 64-bit nonce ([HASH-3], SPEC §6), so Stratum
jobs, built for an 80-byte header with a 32-bit nonce, cannot describe it. This protocol is for Lataris
miners.

## 1. Overview

- A miner opens a TCP connection to the pool and keeps it open.
- `subscribe` gives the miner an `extranonce1` (4 bytes) that only its connection uses.
- `authorize` names the payout address. There is no password: the address is the account.
- The pool sends jobs (`notify`) built from the node's `getblocktemplate` and the share target
  (`set_target`). Every coinbase pays the **pool's** address; the pool owes miners by the PPLNS
  ledger (§8).
- The miner searches its part of the job's space and sends hashes at or below the share target
  (`submit`). The pool checks each one (§6) and submits a block to the node when a share also meets
  the block target.

## 2. Framing

- Plain TCP (no TLS in v2, see §10). Each message is one JSON object on one line, UTF-8, ended by
  `\n` (a `\r` before it is ignored). Empty lines are ignored.
- A miner's line is at most **4,096 bytes** including the newline; a longer line closes the
  connection. The pool's lines are much shorter in practice (a job with a 16-step branch is
  about 2 KiB); miners should accept lines of up to **65,536 bytes**.
- Hashes (`prev`, `merkle_root`, branch entries) are 64 hex digits in **header byte order**: the
  32 bytes exactly as they appear in the 120-byte header, which is also how `getblocktemplate`,
  `getblock` and the explorer print them (Lataris does not reverse hashes for display).
- Targets are 64 hex digits, **big-endian**: a proof-of-work hash meets a target when its 32 bytes, read as
  a big-endian number, are at most the target ([POW-3], [CONV-3]).
- `bits` is the header's `bits` as 8 hex digits of the `u32` value (`"1f00ffff"`).
- `time` and `nonce` are JSON integers up to 2^64 − 1. A client must read and write them as exact
  64-bit integers (not as floating point).

## 3. Messages

Requests (miner to pool):

```json
{"id": 1, "method": "subscribe", "params": {"agent": "ltr-miner/0.1.0"}}
```

`id` is a non-negative integer or a string; it is echoed in the response. `params` is an object (or
absent). Responses (pool to miner):

```json
{"id": 1, "result": {...}, "error": null}
{"id": 1, "result": null, "error": {"code": 23, "message": "hash above the share target"}}
```

Notifications (pool to miner) have `"id": null` and a `method`. They can arrive at any time,
including between a request and its response.

| Code | Meaning |
|---|---|
| −32700 | The line is not JSON |
| −32600 | Not a request object, or a bad `id` |
| −32601 | Unknown method |
| −32602 | Missing or malformed parameters |
| 20 | Other (also: too many shares on one tip, §6) |
| 21 | Job not found (never sent on this connection, or one of more than 16 jobs ago) |
| 22 | Duplicate share |
| 23 | Hash above the share target |
| 24 | Not authorized (`submit` before `authorize`, or a second address on one connection) |
| 25 | Not subscribed (`authorize` before `subscribe`) |
| 26 | Stale: the job's parent block is no longer the tip |
| 27 | `time` outside the allowed window |
| 28 | `extranonce2` has the wrong length |
| 29 | The payout address is not valid for the pool's network |
| 30 | The miner did not ask for this protocol version in `subscribe` |
| 31 | More shares a second than the connection may send (§6) |

### `subscribe`
Params: `protocol` (required: `"lataris-pool/2"`; anything else, or nothing, is error 30), `agent`
(optional, printable ASCII, at most 64 bytes). Result:

```json
{"protocol": "lataris-pool/2", "network": "main", "extranonce1": "1c68263c", "extranonce2_size": 4}
```

`extranonce1` is unique among the pool's open connections (a counter from a random start, so a
restarted pool does not hand a reconnecting miner the headers it had before).

### `authorize`
Params: `user` (a Lataris address of the pool's network, required), `worker` (optional, printable
ASCII, at most 64 bytes; shown in logs only). Result `true`. The address is checked with the same
parser as the wallet (checksum, network prefix); a wrong network or a typo is error 29. One
connection has one address; authorizing the same address again is harmless (result `true`, nothing
changes), another is error 24. A miner that has heard nothing for a while can therefore repeat its
`authorize` to learn whether the connection still works; `ltr-miner` does so after 60 s without a line from
the pool.

After a successful `authorize` the pool sends `set_target`, then `notify` for the current template
(if it has one).

### `notify` (pool to miner)

```json
{"id": null, "method": "notify", "params": {
  "job_id": "0", "height": 1234, "version": 1,
  "prev": "<64 hex>", "coinbase1": "<hex>", "coinbase2": "<hex>",
  "merkle_root": "<64 hex>", "witness_branch": ["<64 hex>", ...],
  "bits": "1f00ffff", "target": "<64 hex>", "share_target": "<64 hex>",
  "seed_hash": "<64 hex>", "next_seed_hash": null,
  "min_time": 1796585000, "time": 1796585661, "max_time_ahead": 600, "clean": true}}
```

| Field | Meaning |
|---|---|
| `job_id` | This job's id on this connection (short hex). |
| `height` | Height of the block being mined (informational; the coinbase commits to it, [TX-7]). |
| `version`, `prev`, `merkle_root`, `bits` | Header fields, used as given. |
| `coinbase1`, `coinbase2` | The coinbase's wire encoding before `extranonce1` and after `extranonce2` (§4). `coinbase1` ends with the job's salt, so it differs from job to job. |
| `witness_branch` | Siblings of the coinbase's wtxid on its way to `witness_root` (§5). Empty when the block has only the coinbase. |
| `target` | The block target (from `bits`). |
| `share_target` | The target **this job** is judged at. It is the connection's target when the job was sent, or the block target if that is easier, so every block is also a share. |
| `seed_hash` | The RandomX key of the block ([POW-2]): the id of its ancestor at the seed height. The job is hashed under it. |
| `next_seed_hash` | The key the next epoch will use, once its block exists (`null` before): a miner may build that dataset ahead of the switch. |
| `min_time` | Earliest header time (median time past + 1, [BLK-7]). |
| `time` | The pool's clock when it sent the job (never below `min_time`). |
| `max_time_ahead` | How far past the pool's clock a share's `time` may be (seconds). |
| `clean` | `true` when the job is on a new parent (a new block): earlier jobs are now stale. `false` for a new job on the same parent (new transactions, or a new share target). |

A miner should switch to each new job at once. Earlier jobs on the same parent stay valid while they
are among the last 16 jobs of the connection. A job stays the one to work on until another replaces it:
the pool sends none when a share that meets the block target is refused, and none on the same parent
while the template does not change, so a miner must not wait for a new job after a block.

### `set_target` (pool to miner)

```json
{"id": null, "method": "set_target", "params": {"target": "<64 hex>", "work": "16384"}}
```

The connection's new share target, and its `work`: the expected number of hashes per share,
`floor(2^256 / (target + 1))` ([CHAIN-1]'s formula), as a decimal string. It applies to jobs sent
**after** it; the pool always follows a `set_target` with a `notify` carrying the new
`share_target`. A miner should use each job's `share_target`, which is authoritative.

### `submit`
Params: `job_id` (string), `extranonce2` (hex, exactly `extranonce2_size` bytes), `time`, `nonce`.
Result for an accepted share:

```json
{"accepted": true, "block": null}
{"accepted": true, "block": {"hash": "<64 hex>", "result": "accepted"}}
```

`block` is present when the share also met the block target: `result` is `"accepted"` when the node
took the block as its new tip, otherwise the node's `submitblock` answer (`"inconclusive"`,
`"duplicate"`, `"rejected: …"`) or a node error. Refused shares get an error (§3, §6).

## 4. The coinbase

The pool builds one coinbase per template ([TX-6], [TX-7]):

- version 1; one input with the null prevout and sequence `0xFFFFFFFF`;
- one output paying the whole `coinbasevalue` of the template (subsidy plus fees) to the pool's
  address;
- `lock_time` = the block's height;
- one witness item: `tag ‖ salt ‖ extranonce1 ‖ extranonce2`, where `tag` is the pool's coinbase tag
  (at most 88 bytes, so the item is at most the 100 bytes [TX-6] allows) and `salt` is 4 bytes the
  pool chooses per job.

The witness is the last field of a transaction's wire encoding (SPEC §3), so the coinbase's wire bytes
are exactly `coinbase1 ‖ extranonce1 ‖ extranonce2 ‖ coinbase2`, where a job's `coinbase1` ends with
its salt. With one witness item `coinbase2` is empty today; miners must still append it.

Because a txid excludes witnesses ([TX-1]), neither the salt nor the extranonces change the coinbase's
txid, and so never the header's `merkle_root`: it is fixed per template and sent as is. They do change
the coinbase's **wtxid**, which is the first leaf of the `witness_root` tree ([BLK-3]).

No two jobs on a connection have the same salt (it is the job counter's low 32 bits). A template sent
again under a new job id, as after a new share target, therefore gives the miner a header space of its
own: a hash found on one job is not valid on another. Without this a miner could file each hash under
whichever job credits it most (a hash meeting the harder of two targets under the harder job, the rest
under the easier one) and be credited almost twice its work.

## 5. Building the header

For a choice of `extranonce2`, `time` and `nonce`:

1. `coinbase = coinbase1 ‖ extranonce1 ‖ extranonce2 ‖ coinbase2`.
2. `leaf = TaggedHash("LTR/wtxid", coinbase)` ([HASH-1], [TX-1]).
3. For each `b` in `witness_branch`, in order: `leaf = TaggedHash("LTR/merkle", leaf ‖ b)`
   ([HASH-4]). The coinbase is leaf 0, so it is always the left child, and it is never the odd last
   element of a level of two or more, so no step is a bare carry. The result is `witness_root`.
4. `header = version (u32 LE) ‖ prev (32) ‖ merkle_root (32) ‖ witness_root (32) ‖ time (u64 LE) ‖
   bits (u32 LE) ‖ nonce (u64 LE)`: 120 bytes (SPEC §6). `time` is at byte 100, `nonce` at byte 112.
5. `hash = RandomX-LTR(key = seed_hash, input = header)` ([POW-3], [POW-4]); it is a share when it is at
   most `share_target`, and a block when it is also at most `target`. The block's id, which the pool
   reports, is `SHA256d(header)` ([HASH-3]).

### What the miner may choose (and nothing else)

| Field | Freedom |
|---|---|
| `extranonce2` | Any value of `extranonce2_size` (4) bytes: 2^32 coinbases per job. |
| `nonce` | Any 64-bit value: 2^64 headers per coinbase and time. |
| `time` | `min_time ≤ time ≤ pool_clock + max_time_ahead`. A miner should use the job's `time` plus the seconds since the job arrived (the pool's clock, not its own), never below `min_time`. |

Everything else (version, parent, transactions, coinbase outputs and salt, bits) is fixed by the job.
A change to any of them, or a share sent under another job id than the one it was found on, makes the
pool compute a different header from the one the miner hashed, and the share fails with error 23.

`ltr-miner` gives worker `i` the `extranonce2` values `i (2 bytes, big-endian) ‖ roll (2 bytes)`, so
no two of its threads hash the same header, and moves to the next roll after 2^32 nonces.

## 6. How the pool checks a share

In this order; the first failure is the answer:

1. The connection has subscribed and authorized (24 otherwise); the parameters parse (−32602); the share is
   within the connection's rate (31): **one a second** until a share of the connection has been accepted,
   **four a second** after, since every share that reaches step 8 costs the pool a RandomX hash.
2. `job_id` is one of the last 16 jobs sent on this connection (21).
3. The job's parent is the parent of the pool's newest template (26, stale). The pool's newest template
   is used even if this connection has not yet been sent the job for it.
4. `extranonce2` is exactly 4 bytes (28).
5. `min_time ≤ time ≤ max(pool clock, template curtime) + 600` (27). 600 s is well inside the node's
   7,200 s future limit ([BLK-8]), so a block found by a share is never refused as too new.
6. The pool builds the header as in §5 (with this job's salt and this connection's `extranonce1`) and
   takes its id (`SHA256d`, a microsecond).
7. The header's id was not already credited on this job (22). A header belongs to one job (its salt),
   so the ids are remembered per job and forgotten with it: after 16 newer jobs, or when the parent
   changes (the job's shares can then only be stale). Duplicates are found here, before any RandomX
   hash.
8. At most 1,024 shares per connection per parent (20): vardiff keeps the real number near one per
   10 s and a block comes about every minute, so reaching this means the target is far too easy. It
   also bounds the ids a connection's duplicate check remembers. The refusal is not counted as an
   error (§9), and the share counts for vardiff, which makes the target harder at once (§7).
9. The RandomX-LTR hash under the job's `seed_hash` is at most the job's `share_target` (23). This is
   the one expensive step: about 15 ms in light mode on a desktop. A pool that cannot compute it (no
   memory for a cache) answers 20 without counting it against the miner.
10. The share is credited to the address in the ledger with the job's share work (§8).
11. If the hash is also at most the block target, the pool splits the reward over the ledger as it
    stands (§8), assembles the block (the template's transactions after this coinbase) and calls the
    node's `submitblock`. The node checks the block in full; the pool records the split in the ledger
    when the node answers `null` (new tip). When the call fails instead (a timeout, a lost answer), the
    pool asks the node about the block (`getblockheader`) after 2, 5, 10, 20, 30 and 60 s and records
    the split as soon as the block is in the node's active chain; otherwise the block is not credited.

## 7. Vardiff

Each connection has its own share target, stored as a target (not a difficulty). Defaults:

| Setting | Default | `ltr-pool` option |
|---|---|---|
| Wanted seconds per share | 10 | `--share-secs` |
| Retarget interval | 30 s | (fixed) |
| Starting work per share | 2^14 = 16,384 hashes | `--start-work` |
| Easiest share | 2^10 = 1,024 hashes | `--min-work` |
| Hardest share | 2^64 − 1 hashes, and never harder than the block | (fixed) |

At each accepted share, and every 30 s without one, the pool looks at the time since the last
retarget. Once it is at least 30 s, `new_target = target × elapsed / (shares × 10 s)`, kept within ¼×
and 4× of the old target and within the bounds; with no share at all the target becomes 4× easier.
Changes under 25% are not sent (a steady miner is not sent a new target every time), except to reach a
bound.

A miner far faster than its target does not wait for the 30 s: once 16 shares since the last retarget
have come at least four times too often, `new_target = target × elapsed / (shares × 10 s)` at once
(elapsed counted in whole seconds, at least one), at most 64× harder in one step. A miner 2,400 times
too fast for the starting target settles within about five seconds, well before the per-parent cap of
§6. A miner on target sends 16 shares within 30 s with a probability under one in a million, so it
never takes this path. Shares refused only for the per-parent cap count here too. A change is sent as `set_target` followed by a `notify` of the newest template under a new job
id and salt (`clean: false`). Jobs already sent keep the target they were sent with.

All of this is integer arithmetic (512-bit intermediates), no floating point.

## 8. PPLNS and the ledger

### 8.1 The split
"Pay per last N shares". When the pool finds a block that the node accepts, its coinbase value
(subsidy plus fees) is split:

1. The pool fee: `floor(reward × fee_bps / 10,000)` (`--fee-bps`, default 0) to the pool's address.
2. The rest over the most recent shares, newest first, until their work adds up to the window
   `N = window_factor × work(block target)` (`--window-factor`, default 2: on average the shares of
   the last two blocks' worth of work). The oldest share counted is cut so the window is exactly `N`;
   if the ledger holds less work than `N`, every share counts.
3. Each address gets `floor(rest × its work in the window / window work)`; what flooring leaves (less
   than one unit per address) goes to the address whose share found the block.

The pool keeps the shares of **four** windows (of the template each share was found on), not one:
the target changes every block ([DIFF-1]), and when it hardens between a share and the next block,
that block's larger window must still find every share it counts. The split itself is cut at exactly
`N`. (A rise of more than 4× from one block to the next would make the window fall short; every share
the pool still holds then counts.)

The split always adds up to the coinbase value exactly (a test checks this on 300 generated ledgers).
A share's work is `floor(2^256 / (share_target + 1))`, so a share at a harder target counts for more.
PPLNS pays for work since before the block, which removes the gain from hopping between pools
early in a round; the window is chosen by the operator.

### 8.2 The file
Shares are recorded per address per 10-second period: one record holds the work of all the shares an
address had accepted in the period, so the ledger grows with the addresses that mine, not with the
number of shares. In the split the window's oldest record is the one counted in part, as a share was.
A found block first closes the current period. At most 262,144 records are kept in memory (only a
flood of payout addresses reaches it). Beyond that the older half of the records is merged into one
record per address, so no address loses work; if that is not enough, the addresses with the least work
are dropped whole until the ledger is an eighth under the cap. Records are never dropped for their age
while the windows still count them, so such a flood cannot push the miners who have mined longest out
of the window. Merging can move an address's older work later in the order, which matters only where
the window's cut falls inside the merged part.

`--ledger <file>` is JSON lines, appended as records and blocks come:

```json
{"share":{"address":"lt1…","work":"16777216"}}
{"block":{"height":1234,"hash":"…","reward":5000000000,"finder":"lt1…","time":1796585661,
  "payouts":[{"address":"lt1…","units":4950000000},{"address":"lt1…","units":50000000}]}}
```

Each record is written with a single `write`. Block lines are flushed to disk (`fsync`) when
written; share lines are not, so a crash can lose the last period and moments of shares but not a
block's split once it is recorded. On shutdown (`SIGTERM`, Ctrl-C) the current period is written. A crash in the middle of an append leaves a last line without its newline: on
the next start it is dropped with a warning (or kept, if it is a whole record). A bad line anywhere
else stops the pool with `<file> line N: not a ledger record`. After a failed append (a full disk,
say) the next record rewrites the whole file from memory instead of appending after a partial line.

On start the pool waits for the first template and reads the file, dropping, as it reads, shares that
four windows no longer need (so memory follows the window, not the file), then rewrites it compacted
through a temporary file, `fsync`, a rename and an `fsync` of the directory. While running it compacts
the same way whenever the lines appended since the last compaction reach 65,536 and outnumber the
retained records, so the file stays within about twice the retained size plus 65,536 lines.
The ledger runs on a thread of its own: connections queue shares and blocks to it (at most 4,096
waiting; a connection whose share finds the queue full waits for room), so file writes, `fsync` and
compaction never hold up the tasks that serve miners.

### 8.3 Paying out
**Paying is not automated unless you switch it on (§8.4); by default it is not.** `ltr-pool --balances --ledger <file>` asks the node (the same
`--node-url`, cookie or user options as the pool) about every recorded block and prints three
per-address totals in base units:

- **payable**: the block is in the active chain (`getblockhash <height>` equals the recorded hash)
  and its coinbase can be spent in the next block (maturity 1,000 blocks on main, 100 on devnet and
  regtest, [BLK-10]);
- **immature**: in the active chain, coinbase not yet spendable: do not pay yet;
- **orphaned**: no longer in the active chain (a reorganisation replaced it after the node accepted
  it); the pool was never paid for these, and their heights and hashes are listed.

The ledger itself does not follow reorganisations, and it does not record payments: the totals are
what was earned, not what is still owed. The operator pays from the pool's wallet (for example with the
wallet's `sendmany`, `docs/WALLET.md`), keeps their own record of what was paid and subtracts it. If the
node cannot be reached the command fails; `--balances --unchecked` prints one total over every recorded
block without asking the node, marked unchecked. §8.4 pays through `ltr-walletd` from the pool itself.

### 8.4 Automatic payouts
Off by default. Payouts run in a process of their own, `ltr-pool --payouts-only` (with `--address`,
`--ledger` and the node's options, as the pool): it listens on nothing (no miner port, no metrics) and only it
is given the wallet's login. The pool that miners reach refuses `--auto-payout` other than `off` and the
`--payout-wallet-*` options, so code run in it cannot reach the wallet and pay past the caps below; run the two
as different users, the payer able to read the pool's ledger (the deploy kit's `lataris-pool-payouts.service`
does this). `--auto-payout off|dry-run|on` (`LTR_POOL_AUTO_PAYOUT`) chooses; nothing is paid, and the wallet
is never asked anything, unless it is `on`. Every `--payout-interval-secs` (600) the payer reads the ledger
afresh and pays what **mature blocks in the active chain** owe, from the pool's own wallet service
(`ltr-walletd` with the wallet that holds the pool address's coins: `--payout-wallet-url`,
`--payout-wallet-cookie`, `--payout-wallet-password-file`). The pool's own address (the fee) is never paid.

| Flag | Default | |
|---|---|---|
| `--payout-threshold` | 1,000,000,000 (10 LTR) | an address is paid once it is owed this much; less waits and adds up |
| `--payout-batch-cap` | 100,000,000,000 (1,000 LTR) | one transaction pays at most this much in all; what does not fit waits |
| `--payout-max-outputs` | 50 | one transaction pays at most this many addresses, the most owed first |
| `--payout-daily-limit` | 1,000,000,000,000 (10,000 LTR) | all batches in any 24 hours pay at most this much |
| `--payout-interval-secs` | 600 | seconds between rounds |
| `--payout-journal` | `payouts.jsonl` beside the ledger | the record of what was paid |
| `--payout-kill-file` | `payouts.stop` beside the ledger | while it exists, nothing is paid |

Amounts are base units (1 LTR = 100,000,000).

- **Dry run.** `dry-run` works out each round's batch and appends it to the journal as
  `{"dry_run": {"time", "total", "outputs"}}` (once per distinct plan), and logs it; it sends nothing and
  needs no wallet. Run it first, read the journal, then switch to `on`.
- **Kill switch.** `touch payouts.stop` (the kill file) stops payouts at the start of the next round, with
  the pool running and no restart; `rm` it to go on. A batch already signed and journaled is not broadcast
  while the file exists either. If the payer cannot tell whether the file exists (its directory cannot be
  read), nothing is paid either: the round fails and says so.
- **At most once.** A batch is signed first (its txid is known), then written to the journal and flushed to
  disk (`{"batch": N, "state": "prepared", "txid", "pslt", "outputs"}`), and only then broadcast
  (`"sent"`, later `"confirmed"`). From the journal line on, what the batch pays counts as paid, so a crash,
  a restart or a timeout can never pay it a second time. A batch whose broadcast had no answer is looked up
  in the wallet first: confirmed, it is settled; in the mempool, it was sent; otherwise the same signed
  transaction (which can confirm only once) is broadcast again. One the wallet no longer finds after
  10 minutes is broadcast again too. One batch is in flight at a time: the next waits until the last is
  confirmed or refused.
- **Refused.** Only a batch the node refuses on its **first** broadcast, which never reached the network, is
  written `"abandoned"`, and its amounts are owed again. A batch refused later may already have been sent and
  even confirmed (the node refuses a transaction whose outputs are all spent as spending missing inputs), so
  it is written `"unresolved"`: its amounts stay paid, it counts against the daily limit for as long as it is
  unresolved (not only for 24 hours), and every round asks the wallet about it again; confirmed, it is
  settled. It does not hold up the next batch.
- **Not a guess.** The pool never abandons a batch by itself because it is slow or because a resend was
  refused: if a batch never confirms and the node does not refuse its first broadcast, payouts wait, and the
  log says so every round. To release the amounts of a batch in flight or unresolved by hand, once you have
  checked in the wallet that the transaction is gone for good (its coins spent by another transaction that
  confirmed), append `{"batch": N, "state": "abandoned", "time": <now>}` to the journal.
- **Funds.** The wallet needs spendable coins for the batch and its fee; if it has fewer, the round fails
  with the wallet's message and nothing is journaled. Keep the pool wallet's password in the file named by
  `--payout-wallet-password-file` (mode 0600). The deploy kit does not enable any of this: putting the
  pool's wallet on the pool's server is the operator's decision.

`cargo test -p ltr-pool payout` covers the threshold, both caps, the daily window to the second, dry runs,
the kill file (also between signing and broadcast, and one that cannot be looked for, which stops payouts),
a restart after a crash between journaling and broadcast, a refused batch, a vanished one, a batch whose
first broadcast had no answer and whose resend is refused (never paid twice), an unresolved batch in the
daily limit, and the pool's own address. `cargo test -p ltr-pool --bin ltr-pool` covers the split: the pool
refuses payouts and the wallet's options, and the payer listens on nothing.

## 9. Limits, timeouts and metrics

| Limit | Default | Option |
|---|---|---|
| Connections | 1,024 | `--max-connections` |
| Connections per IPv4 address or IPv6 /64 (an IPv4-mapped IPv6 address counts as IPv4) | 4 | `--max-per-ip` |
| Silence after which a connection gives its place to a new one from the same address, when the address has all its connections | 300 s | (fixed) |
| Connections per IPv4 /24 or IPv6 /48 | 64 | `--max-per-subnet` |
| Time to subscribe and authorize | 30 s | (fixed) |
| First accepted share after `authorize` | 90 s, then the connection is closed | (fixed) |
| Authorized connection with no accepted share since the last one (empty lines, repeated `authorize`, refused or stale shares do not count) | 600 s, then the connection is closed | (fixed) |
| One write to a miner | 10 s, then the connection is closed | (fixed) |
| Consecutive refused requests or shares | 50, then the connection is closed (stale shares and shares over the per-parent cap do not count: the first are an ordinary race with a new block, the second met their target and make vardiff retarget at once) | (fixed) |
| Shares above the share target (error 23) beyond the accepted ones: each adds one, each accepted share takes one back, never below zero | 50, then the connection is closed | (fixed) |
| The same, of all connections of one IPv4 /24 or IPv6 /48 together, kept when they close; one is forgiven every 10 s | 200, then a connection from there that has not had a share accepted is closed at its next share, which is not hashed (error 31). One that has had a share accepted is judged by its own count alone: the work of that share is what its misses cost it | (fixed) |
| Line from a miner | 4,096 bytes | (fixed) |
| Jobs remembered per connection | 16 | (fixed) |

A refused connection is closed at once and counted. A miner whose line broke without a word leaves a
connection that looks open to the pool until it times out; so that such ones never keep the same miner
out, a new connection from an address that has all its `--max-per-ip` connections takes the place of the one
silent the longest, if nothing has come on it for 300 s (counted in `ltr_pool_connections_evicted_total`).
`ltr-miner` sends something at least every 60 s or so on a quiet line; an older one that finds no share for
300 s can lose its place this way only to another connection from its own address, and connects again. When all `--max-connections` slots are taken, a
new connection is still served if one of the open connections has not had a share accepted: that one
is closed to make room (from the subnet with the most connections, the oldest first; counted in
`ltr_pool_connections_evicted_total`). Only when every open connection has mined is the new one
refused. The first-share and no-share timeouts mean a slot is held only by a connection that mines;
vardiff makes an idle connection's share target 4× easier every 30 s, so at the defaults (2^24
starting work) about 100,000 hashes per second, far below one CPU core, bring the first share within
90 s 49 times in 50. What the
limits do not stop: someone with many /24s or IPv6 /48s who also mines can still hold up to
`--max-connections` slots. The template poller keeps one
`getblocktemplate` long-poll open (the node answers at once on a new block, after 5 s for new
transactions, or after 60 s), and retries with a backoff of 1 s doubling to 16 s when the node does not
answer. While it cannot reach the node the pool keeps serving the last template.

Metrics (Prometheus text) are served on a **loopback** address only (default `127.0.0.1:<miner port +
1>`, `--metrics off` to disable; a non-loopback address is refused): `ltr_pool_connections`,
`ltr_pool_connections_total`, `ltr_pool_connections_refused_total`,
`ltr_pool_connections_evicted_total`, `ltr_pool_shares_accepted_total`,
`ltr_pool_share_work_total` (sum of accepted share work; its rate is the pool's measured hash rate),
`ltr_pool_shares_rejected_total{reason}`, `ltr_pool_blocks_found_total`,
`ltr_pool_blocks_accepted_total`, `ltr_pool_blocks_rejected_total`, `ltr_pool_node_errors_total`,
`ltr_pool_templates_total`, `ltr_pool_height`, `ltr_pool_workers` (authorized connections).

The same address serves **`GET /stats`** (JSON) and a small **dashboard** page (`/`) that reads it every
10 s. The page, its script and its styles are built into the binary and load nothing from anywhere else;
every answer there carries `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src
'self'; connect-src 'self'; …; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff` and
`Referrer-Policy: no-referrer`. The script writes text only, never markup, so a worker name cannot become
HTML. Every request on this address must name `localhost` or a loopback IP in `Host` (any other name gets
421), so a web page cannot read it through DNS rebinding. Like the metrics they are for the operator: to
show them to others, put a reverse proxy in front
and pass on only `/stats` or the page.

| `/stats` field | |
|---|---|
| `network`, `fee_bps`, `time`, `uptime_secs` | the pool's network and fee, the answer's time (Unix seconds) and seconds since the pool started |
| `windows` | accepted shares in the last 10, 1 and 60 minutes: `{minutes, shares, work, seconds, hashes_per_second, estimate: true}`; `work` and `hashes_per_second` are decimal strings; `seconds` runs from the window's first minute to now, but never before the pool started |
| `hashrate` | the 10-minute window again: the pool's hash rate, an estimate (shares come by luck) |
| `shares` | `{accepted, rejected}` since the pool started |
| `blocks` | `{found, accepted, rejected}` since the pool started, and `recent`: the newest 10 of the ledger, `{height, hash, time, reward}` |
| `job` | the current template, `{height, prev_hash, bits, block_work, transactions, coinbase_value, template}`, or `null` before the first |
| `workers` | `{connected, names_shown, names}`: authorized connections; `names` is `null` unless the pool runs with `--stats-worker-names`, then up to 256 `{name, connections}` |

`/stats` never shows a miner's IP address or payout address. Worker names are off by default because a
miner may put anything in them. Shares are counted per minute for the last hour only (at most 60
entries), so the memory `/stats` uses does not grow with the uptime or the share rate.

## 10. Security notes and limits of v2

- **No TLS, no miner authentication.** Anyone can submit shares for any address (they still have to do
  the work). Someone on the network path can read jobs and shares, or change jobs: a changed job makes
  every share fail at the pool (the pool rebuilds the header from its own template), so the attack shows
  as rejected shares, but the miner's work is lost. Over untrusted networks, run the connection inside
  a tunnel (WireGuard, SSH, stunnel).
- **The operator holds the coins.** Every block pays the pool's address; miners trust the operator to
  pay the ledger. This is the usual trust model of pools; it is not removed by this protocol.
- **One pool, one node.** No failover between nodes or pools in v2.
- **Checking costs the pool a RandomX hash per share.** Duplicates and stale shares are refused first, by
  the header's id; each connection may send one share a second until one is accepted, four a second
  after; at most 4 connections per IP address (`--max-per-ip`). A pool process holds the RandomX
  caches of the current and next key (512 MiB at most).

## 11. Running the reference pool

```sh
cargo build --release -p ltr-pool
ltr-pool --network devnet --address <pool address> --ledger ~/pool/ledger.jsonl \
  --listen 0.0.0.0:47450 --fee-bps 100
```

Defaults: miner port 47350 (main), 47450 (devnet), 47550 (regtest), on `0.0.0.0`; metrics on
`127.0.0.1` one port higher. The node is reached as `ltr-miner` reaches it: `--node-url` (default
`http://127.0.0.1:<RPC port>/`), the cookie in `--datadir`, or `--node-rpcuser`/`--node-rpcpassword`.
`--tag` sets the coinbase tag (default `/ltr-pool/`), `--window-factor` and `--fee-bps` the PPLNS
split, `--share-secs`, `--start-work` and `--min-work` the vardiff. `--stats-worker-names` shows worker names
in `/stats` and on the dashboard (§9). `ltr-pool --balances --ledger <file>` prints the balances and
exits. The dashboard is at `http://127.0.0.1:<miner port + 1>/` on the pool's machine; from another one,
`ssh -L 47451:127.0.0.1:47451 <pool host>` (devnet) and open `http://127.0.0.1:47451/`.

## 12. Tests

`cargo test -p ltr-pool` (unit tests and `bins/ltr-pool/tests/pool.rs`, against an in-process regtest
node and RPC server):

- a job reproduces a block that the node accepts as its new tip (a template with three mempool
  transactions, so the witness branch has two steps);
- a share exactly at the share target is accepted and one unit below it is not (unit test);
- a hash found on one job is refused under another job of the same template judged at a harder
  target, and filing each hash under the job that credits it most earns no more than honest mining
  (unit test);
- a pool block found over the wire is accepted by the node, pays the pool's address, carries
  `tag ‖ salt ‖ extranonce1 ‖ extranonce2` in its witness, and is split in the ledger (with a 1% fee);
- a block whose `submitblock` answer is lost (the node answers after the pool's timeout) is credited
  once the node has it;
- unknown job, short `extranonce2`, out-of-window `time`, duplicate and stale shares are refused with
  their codes over the wire; the order of checks, the 16-job memory, remembered hashes released with
  their job and the tip, the per-parent share cap, and old jobs staying stale when the tip moves back in
  unit tests;
- PPLNS: a worked example with a partly counted share, a window wider than the ledger, a 100% fee, a
  zero reward, and exact sums over 300 generated ledgers; the ledger file survives a restart and is
  compacted; a partial last line (an interrupted append) is dropped while any other bad line is
  refused; a block whose window grew since the shares were found still counts them all; memory and
  file size follow the window, not the uptime; 10,000 shares of two addresses in one period make two
  records; memory holds at most its record cap; shares are taken at once while the ledger thread is
  stalled; a block's payable, immature or orphaned status;
- vardiff moves the target both ways, ignores small changes, and stays within its bounds;
- connection limits per IP (IPv6 counted by /64) and per /24 (IPv6 /48), and the 4,096-byte line
  limit; a new connection takes the place of a silent one from its address, and never of one that
  has just been heard; shares above the target add up across accepted ones until the connection is closed;
  an authorized connection that only sends empty lines and repeated `authorize` is closed at the
  first-share deadline, and one that mined at the no-share timeout; a full pool closes a connection
  that has not mined to serve a new one, and refuses the new one when every connection has mined;
- `ltr-miner`'s pool mode mines blocks through the pool, and stops when the pool refuses its address;
- `/stats` over HTTP after a block and refused shares: the counts match the metrics, the found block and
  the current job are listed, the share windows hold the accepted work, no IP or payout address appears,
  worker names only with `--stats-worker-names`, and the worker count falls back to 0 when the miner
  leaves; the dashboard's page, script and styles are served under the strict policy; a non-loopback
  address is refused;
- the share window counts per minute, forgets after an hour and never holds more than 60 minutes; a
  window is measured from its first minute or the pool's start, whichever is later; the dashboard's files
  name no other origin and never write markup (unit tests).
