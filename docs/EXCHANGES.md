# Integrating Lataris: exchanges and custodians

How a service that holds other people's LTR (an exchange, a payment processor, a custodian) can detect
deposits, decide when they are safe to credit, pay out in batches, estimate fees, find transactions, and keep
most keys offline. Every method and flag named here exists in this repository; the references are
`docs/RPC.md` (the node), `docs/WALLET.md` (the wallet service) and SPEC §8–§9.

**The main network is live** (since 2026-12-14), and its coins may have value to people. Integrate and
test on regtest or the testnet first: testnet coins have no value. `docs/KNOWN_ISSUES.md` lists what is open.

## The parts
| Program | Role for an integrator |
|---|---|
| `latarisd` | your own full node. Never credit deposits from someone else's node or an explorer |
| `ltr-walletd` | a wallet service on the same machine: a hot wallet for payouts, or a **watch-only** wallet whose keys stay on an offline signer |
| `ltr-wallet-cli` | the command line for the service (`call <method> …`), and offline signing (`sign`, `frames`) |
| `packages/sdk-python` | a standard-library Python client: addresses, amounts, `lataris:` links, JSON-RPC with cookie auth, and the chain-work helpers used below |
| `packages/sdk` | the same for TypeScript (`docs/SDK.md`) |

Both services listen on 127.0.0.1 and authenticate with a cookie file (mode 0600) that unlocks the whole API;
the wallet's can spend. Run your integration on the same machine as a user that may read the cookie, or
with `--rpcuser`/`--rpcpassword` on the node. Never expose either port.

Ports (main / devnet / regtest): node RPC 47332 / 47432 / 47532; wallet service 47334 / 47434 / 47534.

## Addresses and amounts
- **Addresses** are Bech32m ([ADDR-1]) with the prefix `lt` (main), `tlt` (devnet) or `rlt` (regtest).
  Version 1 is a single key (P2PQH, `lt1p…`), version 2 a multisig policy (P2PQMS, `lt1z…`). Versions 3
  (P2SLH, `lt1r…`) and 4 (hybrid, `lt1y…`) are savings addresses (ADR 0020): they exist only where savings
  outputs are active, which today is regtest alone; whether and when main activates them is not decided
  (ADR 0016). No other version has an address.
  Validate every withdrawal address with the node's `validateaddress` (`isvalid`, `network`, `lock`), the
  wallet's `validateaddress`, or `lataris_sdk.parse_address(addr, network)`. An address of another network is
  invalid, never "converted".
- **Refuse every version without an address.** A generic Bech32m address library accepts versions 0 to 16;
  Lataris addresses do not. If your code decodes with such a library, accept versions 1 and 2 only, and 3
  and 4 only where savings outputs are active on that network (the SDKs refuse them unless you pass
  `activeVersions` / `active_versions`, whose value your node reports as `savings.address_versions` in
  `getblockchaininfo`; the wallet service decides from its node). A version-3 or 4 output
  where savings are not active is anyone-can-spend by consensus ([LOCK-5]); nodes refuse to relay it
  ([POL-2]), but a miner could include it.
- **Paying a savings address**, once savings are active on the network: the output's dust limit is that of
  its kind, at least 6,000 units for P2SLH and 10,000 for hybrid ([POL-3]), not 5,000; the wallet service
  applies it. An output below it is refused by every node (`sendrawtransaction` error −26).
- **Amounts** have 8 decimals: 1 LTR = 100,000,000 units. Results give each amount twice, as an exact
  decimal string and as an integer: `"amount": "1.50000000"` and `"amount_units": 150000000`. Store the
  integer. **Never use floating point.**
- In **wallet parameters**, an amount is a decimal string of LTR (`"1.5"`), or a whole number meaning
  **whole LTR, not units**: `150000000` would send 150 million LTR. Send strings. The Python SDK's
  `WalletClient` always does.
- Fee rates are integer **units per virtual byte** ([POL-1]); `vsize = ceil(weight / 4)`.
- Payment links are `lataris:<address>?amount=…&label=…&message=…` ([WAL-8]); `ltr-wallet-cli parse-uri`
  and `lataris_sdk.parse_payment_uri` read them with every check of the SPEC.

## Detecting deposits
Two ways, both on your own node and wallet service.

**A. Through the wallet service (simplest).** Give each customer an address of a wallet that watches for it:
- `getnewaddress <label>` hands out a fresh address every time; label it with your customer reference
  (at most 256 characters, no control or text-direction characters). `getreceiveaddress` instead reuses the
  newest address until something pays it: right for a shop, wrong for per-customer deposits.
- Read what arrived with `listunspent` (each coin's `address`, `label`, `amount_units`, `height`,
  `confirmations`), `listreceiveaddresses` (per address: `tx_count`, `received`) or `listtransactions` /
  `gettransaction`.
- For fixed-amount requests, `createinvoice` gives an invoice on its own address, with a status computed from
  the chain (`unpaid`, `pending`, `paid`, `underpaid`, `overpaid`, `expired`, plus `late`), and
  `--webhook-url` posts each change, signed with HMAC-SHA256, at least once, from an outbox on disk
  (`docs/WALLET.md`, "Webhooks"). A webhook's `undone: true` means a reorganisation or a dropped payment took
  something back.

**B. From the node's blocks.** Keep your own table of deposit address programs, follow the node's
`GET /events` stream (`block`, `disconnect`, `tx`, and `lagged` when you fell behind and must re-read), and
read each new block with `getblock <hash> 2`. A `disconnect` event means a block left the active chain:
every deposit you saw in it is unconfirmed again until it reappears in a block.

**Things specific to Lataris**
- **No extended public keys.** ML-DSA keys cannot be derived from public data (ADR 0008). A watch-only
  wallet holds exactly the public keys exported to it (`export-watch`, 1,000 per chain by default, at most
  100,000 per export) and can hand out no others. `getwalletinfo` shows `keys_left` and warns below 100; plan
  batches ahead (`export-watch --start <n> --count <m>` on the signer, then `importwatchkeys` on the
  service).
- **The gap.** A restore from the 24 words finds payments within a window of unused addresses past the last
  one paid ([WAL-5]: at least 20; `ltr-walletd` keeps 100 keys per chain ahead and reports
  `gap_exceeded`). If you hand out more addresses than that in a row that are never paid, a payment beyond
  them is found only by a rescan with a larger window: `ltr-wallet-cli rescan --gap 1000` (or `rescan` with
  `gap`, at most 5,000; the wallet unlocked), which derives those keys, keeps the window and scans again
  from the birth height (`docs/WALLET.md`, "The address window"). Until that scan is back at the tip the
  wallet hands out no deposit address (`getnewaddress` is refused, -8, and `getwalletinfo` shows
  `rescanning: true`): plan the rescan for a quiet time. A watch-only service cannot do this itself:
  export more keys from the signer and `importwatchkeys` them first. Back up `wallet.redb` (not secret, but
  private) as well as the words, so that the addresses you handed out and their labels survive.
- **Never credit an unconfirmed deposit.** Nodes replace a mempool transaction with a conflicting one that
  pays more, without any signal from the sender (full RBF, [POL-6]).
- **Coinbase outputs** mature after 1,000 blocks on main (about 16.7 hours), 100 on devnet and regtest
  ([BLK-10], SPEC §6.1). The wallet reports them as `immature`.

## When to credit: count work, not blocks
**Why not a confirmation count.** Main's blocks come every minute (ADR 0011), so a count of confirmations is a
count of minutes of expected work: "6 confirmations" here is about six minutes of the network's hash rate, not an
hour. And confirmations are never final: Lataris uses SHA-256d proof of work, which can be
rented by the hour, and whoever rents more than the network's honest hash rate for an hour can rewrite an
hour of blocks, whatever the count says (ADR 0014). The ASIC caveat of ADR 0017 (today's SHA-256 ASICs cannot
mine the 120-byte header) narrows who can rent it; it does not remove the risk.

**What to measure.** The work an attacker must redo to remove a payment is the chain work from the payment's
block to the tip:
```
work_on_top = chainwork(tip) − chainwork(parent of the payment's block)
```
Both are in `getblockheader <hash>` (`chainwork`, 64 hex digits; `previousblockhash`), and the tip's in
`getblockchaininfo`. To compare it with time, divide by the network's recent work rate (the chain work of
the last N blocks over their time span). The Python SDK does both:
```python
from lataris_sdk import NodeClient, node_client
node = NodeClient(node_client("regtest"))
node.work_on_top(block_hash)                 # expected header hashes on top of the payment
node.seconds_of_work_on_top(block_hash)      # the same, in seconds of the last 1,440 blocks' rate
```
Both answer 0 for a block that is not in the active chain, also when a reorganisation removes it while
they run. The hashes are the absolute figure; the seconds are relative to the network's own pace (below).
An explorer (`ltr-explorer`, `docs/EXPLORER.md`) shows the same figure as `work_behind` (`hashes`, and
`at_current_rate` over 120 blocks) on block pages and confirmed transactions; use your own node's figures
for crediting.

**A policy to start from (proposal, to be set by each integrator).** The wallet's confirmation meter uses
three steps of work, which with one-minute blocks are 1, 10 and 60 confirmations on main (2, 20 and 120 on
devnet; 1, 1 and 6 on regtest), and calls none of them final (`apps/wallet-web/src/confirm.ts`):

| Amount | Wait for at least | Notes |
|---|---|---|
| small | 60 s of the network's work on top **and** 1 confirmation | the meter's "small" step |
| everyday | 600 s of work **and** 10 confirmations | the meter's "everyday" step |
| large | 3,600 s of work **and** 60 confirmations **and** an absolute floor of hashes on top (`work_on_top`), then more as the amount grows | **the floor is not set** (below); no step is final |

- Take the **largest** of the conditions. The count ignores how much work each block carries. Seconds of
  work catch blocks that carry less work than the window's average, for example a stretch mined after a
  drop in difficulty, or a timestamp-shifted run of easier blocks.
- **Seconds of work are relative, and do not show a weaker network.** They measure the work on top against
  the network's own recent pace. When miners leave, ASERT ([DIFF-1]) lowers the difficulty to follow them;
  the work per block and the recent rate then fall together, and N confirmations still read as about
  N × 60 s. Neither the seconds nor the count show that rewriting that hour now costs a fraction of what it
  did. Only the absolute figure, `work_on_top` in expected header hashes, compared with a fixed floor, does.
- **The absolute floor (open).** Each amount class needs a floor in hashes (`work_on_top` ≥ F), chosen so
  that renting F hashes costs more than the amount is worth to an attacker. ADR 0014 sets out the
  measurement that F should rest on (the rental price of the network's hash rate); until the testnet has
  produced it, there is no figure to quote, and this page quotes none. **Until a floor exists, no
  threshold for large deposits on this page is sound.** Meanwhile, at least compare `work_rate()` with its
  value over a much longer window (for example 30 days) and stop crediting large deposits automatically when
  it has fallen sharply; that check is a suggestion, not a measured rule.
- Measure the rate over a long window (the SDK's default is 1,440 blocks, about a day on main), so that a
  burst of fast blocks cannot make the work on top look larger. The SDK measures the window's time span by
  the median time past of its end blocks ([BLK-7]), which the miner of a single block cannot move; a block's own time may
  run up to 2 hours ahead ([BLK-8]).
- Re-check credited deposits on every `disconnect` event. The wallet does this for its own transactions
  (they go back to pending, and `listwalletevents` records the reorganisation); your ledger must be able to
  take a credit back.
- Monitor reorganisations: the node's `/events`, the wallet's `listwalletevents`, an explorer's
  `/api/reorgs`. A reorganisation deeper than your policy assumed is an incident
  (`docs/INCIDENT_RESPONSE.md`).

## Payouts: batching with `sendmany`
`sendmany` takes `{address: amount, …}`, an optional `fee_rate`, then the spending options (`inputs`,
`add_inputs`, `allow_uneconomic`, `allow_high_fee`, `max_fee_rate`, `max_fee`), and returns `txid`, `fee`,
`vsize` and `fee_rate`. One transaction pays many customers, and that matters because every input carries an
ML-DSA-65 key and signature:

| Part | Weight | Source |
|---|---|---|
| one P2PQH input, signed (ML-DSA-65 key and signature in the witness) | about 5,428 WU (1,357 vB) | ADR 0016, [POL-3] |
| one P2PQH output: value 8 bytes, version 1 byte, length 1 byte, program 32 bytes | 42 bytes, 168 WU | SPEC §3 |
| the largest standard transaction | 400,000 WU | [POL-2] |

So a batch with ten inputs (about 54,000 WU) still has room for about two thousand P2PQH outputs within the
standard limit, while every input you avoid saves about 1,357 vB of fee.
- The object is keyed by address, so one transaction can pay an address once. Two withdrawals to the same
  address in one batch are merged by you, or go in two transactions. The Python SDK's
  `WalletClient.send_many` refuses a list that names an address twice rather than lose a payment.
- **Dust and uneconomic outputs:** every output must carry at least 5,000 units ([POL-3]). An output worth
  less than the fee of spending it later is refused with error −51 unless `allow_uneconomic`.
- **The fee cap** (default 100 units/vB and 0.01 LTR per payment) refuses with error −50. A full 400,000-WU
  batch is 100,000 vB: 0.001 LTR at 1 unit/vB, but 0.1 LTR at 100 units/vB. Set `max_fee` for large batches
  rather than `allow_high_fee`. No rate above 1,000 units/vB is ever built.
- **Unconfirmed chains:** a transaction with its unconfirmed ancestors is at most 25 transactions and
  101,000 vB ([POL-5]). Payouts that spend each other's change hit this; wait for confirmations or spend
  confirmed coins (`inputs`, coin control, `freezecoins`).
- **Stuck payouts:** `bumpfee <txid>` replaces a pending payment with the same payment at a higher rate
  ([POL-6]); `cpfp` speeds up a payment the wallet received. A transaction is dropped from mempools after
  14 days by default ([POL-11]); the wallet then marks it `dropped`.
- Transactions the wallet builds are version 2, with `lock_time` set to the synced height and inputs and
  outputs in random order.

### Paying once: `request_id`
Give every payout call (`send`, `sendmany`, `sendall`) a `request_id`: your own id of that withdrawal or batch,
1 to 64 characters of `A-Z a-z 0-9 . _ : -`, stored in your database before you call. The wallet records it
with the transaction, in one commit, before broadcasting. A repeat with the same id and parameters returns the
first `txid` (`repeated: true`, with its `status`) and pays nothing new, also for two calls at once, after a
restart and after a rescan, and even when fees, the balance or the node changed since; the same id with other
parameters is refused (-8, `request_id_reused`). Every answer and every error echoes the id. See
docs/WALLET.md, "Paying once".

**Check the service first.** An older `ltr-walletd` (release 0.1.1 before this change, same version number)
ignores `request_id` and pays at every repeat. Before the first payout with an id, call `getwalletinfo` and
stop unless it has `request_ids: true`; the SDKs do this and refuse, sending nothing.

**After a restore from the recovery words** the wallet knows no ids: find each open payout in
`listtransactions` before repeating it. **A dropped payout** (`status: dropped`) is not paid again under its
id; spend one of its coins to yourself first (`send` to an own address with that coin in `inputs`) so the old
transaction can never confirm, then pay under a new id.

**The rule for an ambiguous result** (a timeout, a broken connection, a crash of your payout worker before it
stored the answer): repeat the call with the **same** `request_id` and the **same** parameters, as often as
needed, until it answers. Never retry a payout with a new id, and never mark it failed, until a repeat has
answered: only an answer tells you whether it paid. An error that carries a `txid` means the payment is
recorded under the id and its broadcast failed; the repeat hands the same transaction to the node again. Give
your client a timeout longer than the wallet service's 60-second wait for its node (the SDKs wait 90 s for a
payment), so that a slow node is answered rather than retried.

## Fee estimation
- **The node:** `estimatesmartfee <conf_target>` (1 to 1,008 blocks) answers `feerate` in units/vB and
  `source`: `history` when it comes from how fast transactions at each rate confirmed ([POL-12]), `mempool`
  while there is not enough history. Never below the minimum relay rate of 1 unit/vB.
- **The wallet service:** `estimatefees` gives `fast`, `normal` and `slow` (`{fee_rate, blocks}` for 1, 6 and
  144 blocks), `estimated` (false while the node has no fee history), `spend_cost` (what spending one P2PQH
  output costs at the normal rate) and `fee_cap`. Without `fee_rate`, `send` and `sendmany` use the node's
  `estimatesmartfee 6`.
- Targets are in **blocks**, and blocks are one minute on main: 6 blocks is about six minutes.
- Because inputs are large, **consolidate** many small deposits into fewer coins when fees are low (a
  `send` to your own address with `inputs`), rather than during a payout rush.

## Finding transactions: `--txindex`
- `latarisd --txindex` keeps `indexes/txindex.redb` (txid → block). With it, `getrawtransaction <txid> true`
  finds any confirmed transaction; without it, a confirmed transaction needs its block hash as the third
  parameter. `getindexinfo` reports whether the index has caught up (`synced`, `best_block_height`). The
  index follows reorganisations by itself; consensus never reads it.
- `gettxoutproof [txids]` gives a proof that transactions are in a block ([RPC-1]), and `verifytxoutproof`
  checks one (it needs only headers).
- `--blockfilterindex` serves compact block filters (`getblockfilter`, [P2P-20]).
- A pruning node (`--prune`) deletes old blocks: `getblock` and `getrawtransaction` then answer "block not
  available (pruned data)". `--profile small` does not prune when `--txindex` or `--blockfilterindex` is on
  ([OPS-3]). Custodians should not prune.

## Cold storage
Keep most funds where no online machine can spend them.

**Watch-only online, signer offline.** The signer is an offline machine with `ltr-wallet-cli` and the
words; the online service watches with exported public keys and builds payments as PSLTs ([WAL-4]):
```sh
# Offline: create the signer and export public keys.
ltr-wallet-cli --network regtest --walletdir ~/signer create
ltr-wallet-cli --network regtest --walletdir ~/signer export-watch > keys.json
# Online: watch, and build an unsigned payment.
ltr-wallet-cli --network regtest call createwatchonly - < keys.json
# It scans the chain first; until `getwalletinfo` shows "rescanning": false it hands out no address.
ltr-wallet-cli --network regtest call createpslt '{"rlt1…": "3"}'
# Offline: sign; it shows what the PSLT really pays and asks.
ltr-wallet-cli --network regtest --walletdir ~/signer sign <PSLT base64>
# Online: broadcast.
ltr-wallet-cli --network regtest call finalizepslt <signed PSLT>
```
The PSLT can cross the air gap as a file or as animated QR frames ([WAL-10]: `encodepsltframes`,
`decodepsltframes`, `ltr-wallet-cli frames encode|decode`, or the web wallet's "Move a payment"). The
signer judges which outputs are its own from its own keys and refuses a PSLT that labels a foreign output
as change; it refuses a fee rate above 1,000 units/vB or (when something is sent away) a fee larger than the amount
sent, unless told (`--allow-high-fee`). `docs/SIGNER.md` is the specification for such signers.

**Check every deposit address on a second machine.** The online service hands out the deposit addresses,
so a compromised service could hand out an attacker's address, and the signer would never see it in a
payment (signers see payments out, not deposits). Check each address before it is given to a customer,
on a machine the online service cannot reach. Either:
- **offline, on the signer** (or another offline machine with the signer's wallet): ask the online
  service where the address is (`validateaddress` gives its `index`), carry the address and the index
  across the air gap, and run `ltr-wallet-cli --walletdir ~/signer check-address <address> --index <index>`.
  It needs no node or network, computes the address at that index from the signer's own keys (one key per
  chain, however far the index is; an HD signer's password is asked for when the key is past its pool;
  never on the command line), and must answer `mine: true`; otherwise it exits 1 saying the address is
  not this wallet's at that index. Without `--index` it searches only the first `--search` indices
  (1,000 by default, at most 10,000), so a later deposit address is reported as not found there. `ltr-wallet-cli addresses --start <n> --count <k>`
  prints a range ahead of time to compare against what the service hands out;
- or **online, on a second watch-only service** on another machine from the same exported bundle (checked
  by SHA-256 against the signer's copy, over a second channel), whose `validateaddress` must answer
  `mine: true` (it holds the key of that address, `docs/WALLET.md`). It must not share the first one's
  machine, account or configuration.

Do this per address, not once at setup: a check of the first address says nothing about addresses handed
out after a later compromise. The offline check carries one address per check across the air gap by hand
(or a printed range by removable media); the second service is easier to automate but is itself online.

**Multisig.** A 2-of-3 P2PQMS setup ([WAL-7]) with keys on separate machines and people, one of them
offline: `docs/CUSTODY.md` walks through it, with recovery. Each cosigner exports its multisig keys
(`export-watch --multisig`); a coordinator holding no key watches and builds (`createmultisig`); each
cosigner signs on its own machine; the coordinator combines (`combinepslt`) and broadcasts
(`finalizepslt`). Multisig keys run out like watch-only keys: export more from every cosigner, in the same
order (`exportmultisigkeys` with `start`, `importmultisigkeys`).

## Operations
- Node health: `gethealth` (`status`, `warnings` with stable codes), and `--metricsport` for Prometheus.
  Stop crediting while `initialblockdownload` is true or `stale_tip` is raised.
- Wallet health: `getwallethealth` (backup last verified, keys left, payments waiting over 24 hours, recent
  reorganisations, the node connection).
- Keep the wallet service and node on the same machine, the cookies readable only by the integration's
  user, and the wallet locked except while signing (`unlock` with a timeout).
- Subscribe to security advisories (`SECURITY.md`) and plan for patch releases (`docs/STABILITY.md`,
  proposal).

## Checklist
1. Own node, own wallet service, on loopback; cookies readable by one user.
2. Amounts as integers of units in storage, decimal strings on the wire; no floats.
3. Per-customer addresses from `getnewaddress`; `wallet.redb` backed up; key batches planned for watch-only.
4. Credit by work on top **and** confirmations, per amount, with an absolute floor of hashes for large
   amounts (not set yet: until it is, large deposits have no sound threshold); never unconfirmed; re-check
   on `disconnect`.
5. Every deposit address confirmed before it is handed out: offline on the signer (`check-address --index`), or on a
   second, independent watch-only service (`validateaddress`).
6. Payouts batched with `sendmany`, one address once per transaction, `max_fee` set for large batches; every
   payout with a `request_id`, repeated with the same id after a timeout.
7. Most funds in a watch-only or 2-of-3 setup with offline signers (`docs/CUSTODY.md`).
8. `--txindex` on, no pruning.
9. Monitoring of `gethealth`, `getwallethealth`, reorganisations; an incident plan
   (`docs/INCIDENT_RESPONSE.md`).
