# The light client (`crates/ltr-light`)

The Android wallet does not run a node. It follows the chain through `ltr-light`, which downloads
every block header, learns from compact block filters ([P2P-20]) which blocks concern the wallet,
and fetches only those blocks. Nodes started with `--blockfilterindex` serve the filters over the
ordinary P2P protocol; no new message is needed.

## What it checks and what it trusts

| Data | How it is checked |
|---|---|
| Headers | Every header as a full node checks it, except that RandomX is computed for a selection (below): the links, valid `bits` within the limit ([POW-1]), the `bits` ASERT requires ([DIFF-1]), time after the median of the last 11 ([BLK-7]) and at most 2 hours ahead ([BLK-8]). The chain with the most work wins, whichever peer sent it. |
| Filter headers | Taken only where peers from at least 2 network groups (an IPv4 /16, an IPv6 /32) that serve filters agree: several connections from one network count once. A disagreement is settled by evidence where possible (below); otherwise by a strict majority of network groups; otherwise the client stops at the disputed height until another filter peer joins. |
| Filters | Each must hash into the verified filter-header chain. A peer that sends one that does not is banned. |
| Blocks | Fetched by hash; the header must be the one held for that height, and the merkle and witness roots must commit to the transactions ([HASH-4], `check_block`), with the coinbase naming the height ([TX-7]). |
| Transactions | Not validated: the client has no coins to check them against. It trusts the chain's work, as every light client does. |

**Proof of work: what is hashed, and a checkpoint.** RandomX-LTR ([POW-3]) costs tens of milliseconds a
header on a phone, and a year of main is 525,600 headers, so a batch that extends the client's chain is not hashed
whole (`src/powcheck.rs`):
- **Extending the chain: the window, the last day, samples.** Every header among the last `light_window` of the
  batch (main 60, testnet 120, regtest 6) is hashed, and so is every header whose time is within a day of the
  client's clock (`ALWAYS_CHECKED_SECS`). Once synced, every new header is both. Each other header is hashed with
  probability `min(1, λ·w)`, with `w` its claimed work and `λ = ln(10⁶) / F`, where `F` is the work of one day of
  blocks at the batch tip's `bits`. The draws come from the client's own randomness after the headers arrived, so
  a peer cannot know which will be checked. The expected number of samples grows with the gap, with no cap: about
  97 for a week of main, 415 for a month, 5,040 for a year.
- **A fork with more work: every header.** Before a branch replaces the client's chain, every header above the
  fork point (and the checkpoint) is hashed, never sampled; honest reorganisations are a block or two deep. Headers
  under keys whose cache the engine holds are checked first, and a fork's keys are never pinned, so a fork without
  work fails before any cache is built for it, and a key of its own waits for the engine's limit on other keys
  (one cache every 10 s, never in place of the active chain's). A branch with no more work than the tip is kept
  without hashing until it overtakes.
- **Failures.** A header that fails bans the peer, keeps nothing of its batch, and is remembered (the last 1,024):
  the same chain sent again, or a header on a failed one, is refused and its sender banned without hashing. A batch
  the engine cannot check now (its cache slots spoken for, or no memory) is not a verdict: nothing is kept, and the
  client asks the peer again two seconds later.
- **The checkpoint.** A release may name a checkpoint (height, id, time; `Params::light_checkpoint`; none yet on
  any network). Headers up to it are not hashed, and every chain must pass through it. A release renews it; past
  180 days (`LIGHT_CHECKPOINT_MAX_AGE`) the client still syncs and samples, but `Status::verification` is
  `NotVerifiedEnough` and a wallet shows no payment as final until the app is updated.

**What sampling protects, and what it does not.** A run of headers without proof of work claiming work `X` in one
batch escapes the samples with probability at most `e^(−λX) = 10^(−6·X/F)`: one in a million only for a run that
claims a day of work. A shorter run often escapes: about 56 % for an hour of blocks, 18 % for three hours, 3 % for
six (security review D, H1). So sampling is used only where such a run cannot be recent:
- in a fork with more work than the client's chain it is never sampled (above);
- in a batch that extends the client's chain (a first sync, or a client that was away), it is sampled only if its
  headers are more than a day old by their own times. A header's time can lag its parent's by only a few minutes
  ([BLK-7]), so the run forks off a block more than a day old, and to stay ahead of the honest chain it must
  outweigh the work `W ≥ F` of the honest blocks above that block, less the real work the attacker mined meanwhile:
  `q/(1−q)·W` with a fraction `q` of the hash rate. It escapes with probability at most `10^(−6·(1 − q/(1−q)))` per
  victim (`F` at the honest difficulty): about 3·10⁻⁵ at `q` = 20 %, 4·10⁻⁴ at 30 %, and no bound as `q` nears
  50 %, a majority, which can rewrite the chain anyway. The same client cannot be offered a failed chain again, and
  another run means mining the real work on top of it again.

What an attacker needs: to replace the client's chain, real work on every header above the fork point; to fake a
recent payment to a client that was away, real work on every header of the last day and of the window; for an
older run without work, the odds above. At launch, when a block is about 2^16 RandomX hashes, the window alone is
about 40 minutes of a laptop mining at 1.7 kH/s (docs/MINING.md); the cost grows with the network's hash rate. The
browser wallet does not run this client: it trusts its wallet service.

**Settling a filter-header disagreement.** At the first height where peers' filter headers differ,
the client fetches the block and, from one peer of each side, the filter that side claims. A side
whose filter does not hash to what it claimed is lying about its own data and is banned. A filter
must hold the lock of every output the block creates (data carriers excepted) and can hold no more
distinct locks than the block creates plus one per input it spends; a side whose filter fails that
is banned. If more than one side is left, the one with strictly more network groups than all the
others together wins; the others are disconnected but not banned, since the block could not show
them wrong. A tie that nothing settles is reported as `Status::conflict` and the scan waits there.
A peer whose checkpoints contradict filter headers already verified is banned; one whose filter
headers contradict them is disconnected.

**What a lying majority can do.** Filters list what a block spends, which only the spent outputs
show. A majority of peers that agree on a false filter for a block can hide a spend of one of the
wallet's coins from it (never a payment to it: a missing created lock is caught by the evidence).
The wallet would then show that coin as unspent until it tries to spend it. Connecting to peers in
different networks (the DNS seeds, the fixed seeds, addresses learned from peers) is the defence.

**Privacy.** Filters are downloaded for every block, so peers learn nothing from which ones are
asked for. A matching block is fetched by itself, which tells the peer that served it that the
block may concern the wallet (about once in 784,931 non-wallet locks per block, a block matches by
chance). Transactions are sent to two peers.

## How it works

`Engine` (`src/engine.rs`) holds every decision and does no I/O: it takes `Input`s (a connection
made, a message, a disconnection, a timer tick, locks to watch, a transaction to send) and returns
`Output`s (send, disconnect, dial). The driver (`src/driver.rs`) runs it on a thread of its own,
with a reader and a writer thread per connection over blocking sockets; the tests drive the same
engine with simulated peers. The engine thread never waits on a peer: at most 2,048 messages
(32 MiB) of one peer wait for it, beyond which that peer is not read; at most 1,024 messages wait
to be written to one peer, and a peer that lets them pile up does not read and is disconnected.

1. **Peers.** `LightConfig::connect` (only these), else `addnode`, the network's DNS seeds
   ([P2P-23]), addresses peers announce, and the fixed seeds after a minute without a peer. At most
   `max_peers` (8), one per network group apart from the addresses the user named. Announced
   addresses go into an address book (`src/addrbook.rs`) filed by who announced them: at most 100
   entries of one `addr` message and 200 of one connection are looked at, one announcing network
   keeps at most 64 addresses and one network group 4, gossip of addresses that are not routable is
   refused, and a full book drops the oldest address of its largest source. Dials take the sources
   in turn, the DNS seeds first, so one peer's flood cannot fill the book or the connections.
   A handshake must finish within 30 s in all, however the peer paces it. Each connection offers the encrypted transport first and falls back to v1 when
   the peer closes on the v2 hello ([P2P-14]). The client sends `version` with no services, not
   listening, and asking for transaction announcements (to hear its broadcasts back).
2. **Headers.** `getheaders` to every peer on connecting and after every full batch; announcements
   are taken as they come. A peer's branch with less work is kept (up to 20,000 headers) until it
   overtakes the active chain. A reorganisation truncates the header and filter-header files at the
   fork and rescans from there.
3. **Filter headers.** `getcfcheckpt` to every filter peer; the ranges between agreed checkpoints
   come from one peer at a time and must land on each checkpoint. Past the last agreed checkpoint
   every filter peer is asked for the same `getcfheaders` range and the answers compared. A peer
   whose checkpoint contradicts the verified chain is banned once the chain reaches it.
4. **Filters.** `getcfilters`, at most 1,000 at a time, from the filter peers in turn, never from a
   peer without the `FILTERS` service bit (such a node disconnects any filter request). Each filter
   is matched against the watched locks.
5. **A growing lock set.** The wallet's address window grows as payments are found. New locks are
   checked against every height already scanned (from a filter cache, 32 MiB by default, or by
   downloading the filters again). A match there is *late*: the wallet passed over a payment.
6. **Blocks.** A matching height's block is fetched at once (`getdata`) and checked.
7. **Broadcasts.** A transaction goes to two peers, or to one when only two are connected, so that
   another can confirm it: it counts as confirmed when a peer it was not sent to announces it
   (`inv`), or, after 10 s without that, serves it when asked (`getdata`). Until it is seen in a
   block it is sent again every ten minutes: a peer may have dropped it from its mempool.

Bans last 24 hours and apply to the peer's IP address on any port (a local address, as in tests,
with its port). A peer that does not answer is dropped from the step it was part of, never banned;
after three missed answers it is disconnected. Nothing is decided for the wallet until the header
chain has at least the network's `minimum_chain_work` (`LightConfig::min_chain_work`), so a client
cut off from honest peers from the start is not shown a cheap chain.

## Files

In `LightConfig::dir` (on Android, the app's files directory):

- `headers.dat`: every header from genesis with its chain work (160 bytes a block with its check
  bytes: about 84 MB a year of one-minute blocks, twice that on the testnet's 30-second blocks).
- `cfheaders.dat`: each verified filter header with its block's hash (72 bytes a block).

Both are fixed-size records, each followed by 8 check bytes, appended in order and cut off at the
end only. A record that a crash left partial or garbled is dropped when the file is opened, and the
filter headers of blocks no longer on the header chain are dropped too, so a reorganisation cut
short by a crash cannot leave stale data behind.

## Using it

The Android app runs the wallet service itself (`ltr-walletd`'s `Service`, every method of
`ltr-wallet-api`) in-process, with `LightNode` as its node:

```rust
let mut cfg = LightConfig::new(Network::Devnet, files_dir.join("light"));
cfg.scan_start = 0; // or the wallet's birth height
let light = Arc::new(Light::start(cfg)?);
let node = LightNode::new(Arc::clone(&light));
let service = Arc::new(Service::open(service_config, node.clone())?);
let weak = Arc::downgrade(&service);
node.follow_wallet(move || weak.upgrade()?.wallet()); // whose locks to watch
// then the service's sync and event threads, and ltr_wallet_api::call for every method
```

- **`ChainSource`** (`LightSource`, which `LightNode` wraps): its tip is the last *decided* height
  (every height up to it checked against every watched lock); a matching height comes as its
  verified block and any other as its header with no transactions. The locks come from
  `Wallet::watched_locks()` (every key of the window, multisig P2PQMS and savings locks), asked for
  again whenever the wallet may have widened its window. When a re-check finds a payment in a block
  already passed, `rescan_from` reports it and `ltr_wallet::sync` rolls back to just below it.
  `caught_up` holds when every header has its filter checked, the tip is less than a day old, and
  at least two filter peers are connected with no conflict.
- **Mempool:** the client's own broadcasts not yet seen in a block, while a peer they were not
  sent to has shown it holds them, or for 10 minutes after sending (a light client hears of no
  refusal). Incoming payments are seen from their first confirmation: the client does not watch
  the mempool.
- **`NodeApi`** (`LightNode`): `broadcast` sends to two peers (one when only two are connected)
  and returns once a peer has it; `fee_rate` is the relay policy minimum, 1 unit/vB, since there is
  no mempool to estimate from, and a payment that waits too long is sped up with `bumpfee`
  (replace-by-fee); `mempool_entry` is `None` (a light client never sees the coins a transaction
  spends, so never its fee: `cpfp` needs a node); `best_block_hash` and `header` come from the
  header chain (the last 50,000 blocks by hash); `follow_events` sends `block` whenever the tip or
  the scanned height moves.
- **Confirmations:** `LightNode::payment_state(height)` (`PaymentState::of`) counts a payment from
  1 confirmation (about a minute on the testnet's 30 s blocks) and calls it confirmed from
  `LightConfig::confirmed_at` (3) on.

`ltr-light` depends on `ltr-p2p` without its `node` feature: `cargo tree -p ltr-light -e normal`
lists no `ltr-node`, `ltr-chain`, `ltr-mempool` or `ltr-storage`.

## Testing

- Unit tests beside each module, and `src/engine_tests.rs`: the engine against simulated peers that
  serve a synthetic regtest chain, honest or lying (wrong filter headers, an impossible filter, a
  plausible alternative), silent, or without filters.
- `tests/regtest.rs` and `tests/service.rs`: against real `latarisd --blockfilterindex` nodes
  started by the test; `service.rs` runs the wallet service's methods over `LightNode` (create,
  receive, confirmations, send, events, restore from the words). Build the node first:
  `cargo build -p latarisd && cargo test -p ltr-light` (or set `LATARISD` to the binary).
- Every test that opens a socket has a hard deadline (30 s for the unit tests, 300 s for each
  functional test, which then stops the nodes it started), so a hang fails at once instead of
  holding the shared build lock.
