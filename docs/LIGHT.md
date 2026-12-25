# The light client (`crates/ltr-light`)

The Android wallet does not run a node. It follows the chain through `ltr-light`, which downloads
every block header, learns from compact block filters ([P2P-20]) which blocks concern the wallet,
and fetches only those blocks. Nodes started with `--blockfilterindex` serve the filters over the
ordinary P2P protocol; no new message is needed. Filters are believed only when nodes in two
different networks agree on them; while that cannot be checked, the client reads every block
whole instead (block mode, below).

## What it checks and what it trusts

| Data | How it is checked |
|---|---|
| Headers | Every header as a full node checks it, except that RandomX is computed for a selection (below): the links, valid `bits` within the limit ([POW-1]), the `bits` ASERT requires ([DIFF-1]), time after the median of the last 11 ([BLK-7]) and at most 2 hours ahead ([BLK-8]). The chain with the most work wins, whichever peer sent it. |
| Filter headers | Taken only where peers from at least 2 network groups (an IPv4 /16, an IPv6 /32) that serve filters agree: several connections from one network count once. A disagreement is settled by evidence where possible (below); otherwise by a strict majority of network groups; otherwise the client stops at the disputed height until another filter peer joins. |
| Filters | Each must hash into the verified filter-header chain. A peer that sends one that does not is banned. |
| Blocks | Fetched by hash; the header must be the one held for that height, and the merkle and witness roots must commit to the transactions ([HASH-4], `check_block`), with the coinbase naming the height ([TX-7]). A peer that sends a block that fails this is banned; a block other than the one asked for is ignored. |
| Block mode | Every block from the scan's start, checked as above, from any peer that serves blocks; no filter is used. It trusts the header chain (the most work, checked as above), which on main must hold the scan checkpoint (below). |
| Transactions | Not validated: the client has no coins to check them against. It trusts the chain's work, as every light client does. |
| Peers | The seeds a release pins (`src/pins.rs`) must prove their node's identity ([P2P-16]), as a node's pinned `addnode` must; any other peer is unauthenticated. `Status::trust` says whether an authenticated seed backs the chain (below, "Who it trusts"). |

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
  (one cache every 10 s, or every 60 s in place of the active chain's). A branch with no more work than the tip is kept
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
them wrong. A tie that nothing settles is reported as `Status::conflict`: the cross-check cannot be made
there, so the scan goes on in block mode (below) until a filter peer from another network group
breaks the tie, or waits there with block mode off.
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

**Block mode: when filters cannot be cross-checked.** The rule above stays: a filter header is
taken only when filter peers in at least `min_filter_peers` (2) network groups agree on it. When
the connected filter peers are in fewer groups than that for 15 seconds (one public node that
serves filters, as on main at launch, or none), or their filter headers disagree and nothing
settles it (a tie, above; one node serving false filter headers would otherwise stop the scan for
as long as it stays connected), the client does not wait: it reads whole blocks
instead (`LightConfig::block_scan`, on by default; off, the client waits for filter peers as it did
before).
- **How a height is decided.** In filter mode, as before: its filter, which hashes into filter
  headers that two network groups agreed on, has been matched against every watched lock. In block
  mode: its block, fetched from any peer that serves blocks, matches the header the client holds
  for that height (the same check a disagreement round makes of the block it fetches: the header,
  the merkle and witness roots, the coinbase's height), and the wallet is given that whole block, as
  a full node would give it. No filter is used for it, whoever sent one. Either way the heights are
  decided in order, one after the other: a height neither mode checked is never decided, and none
  is skipped.
- **Switching.** Filter mode is used whenever the cross-check can be made, at once when a second
  filter peer joins; after a tie, only once a new round settles it, and that round starts when a
  filter peer from a network group that took no part in the tie's round has the header tip
  (connected before or after the tie; a peer of the tie's groups reconnecting, the liar included,
  starts none; a round that ends in the same tie again leaves block mode running); block mode
  only while it cannot. A disagreement
  that a majority of network groups or the block settles never leads to block mode. The scan goes on from the first height not
  yet decided, in whichever mode. Heights below a verified filter header are still taken from
  filters when a filter peer is connected (a single peer can serve those: the headers they must
  hash into were already cross-checked). A reorganisation rewinds both alike. The scan's progress
  is kept in memory only; after a restart it begins at the wallet's next height
  (`Input::ScanFrom`, sent by `LightSource::with_from`, as the app's `LightNode` does), or at its
  birth height while a restore's first scan or a rescan runs. Until the scan decides a height
  there, the height below that start counts as decided (the wallet's stored progress decided
  it), never above the header tip: a wallet restarted at the network's tip is given that tip
  at once, not after the next block. It is a height, not a block: no block is served or applied
  for it that this run did not decide (blocks come only from the scan's start on, a wallet that
  needs a lower height starts the scan again there, and the wallet checks its own blocks' hashes
  against the header chain). That start is raised only once, and
  only to a height the scan has not reached yet, even when it has decided some heights below it
  (those are then forgotten and nothing is reported for them): only a wallet that gives its
  starting height after the scan has already gone past it (the wallet busy for that long when
  the light client starts) leaves the scan reading from the first block. A caller that needs a lower height starts the scan again there:
  a rollback, another wallet, or an open swap (or a pending swap restore), whose index reads the
  chain again from ten blocks below the wallet's birth at every start of the app. The scan then
  reads from there once and is never raised again in that run, so the blocks below the wallet's
  tip are read again while a swap is open; without one, nothing below the tip is. A swap's index
  also reads again from ten blocks below the birth whenever the block it read last leaves the
  chain, a reorganisation of the tip included (`docs/KNOWN_ISSUES.md`).
- **A wallet's new addresses.** A height read whole needs no re-check when the wallet's address
  window grows: the wallet saw all of it. Heights decided by filters are re-checked as before; if
  no filter peer is left to serve their filters, they are read whole too and the wallet goes back
  to the first of them. A re-check covers the heights scanned since the scan started; after a
  restart that is from the wallet's next height (lower with an open swap), and nothing below
  where the scan started is checked again for addresses the wallet learns later, as a wallet on a full node does not read old blocks again
  either: a payment there is found by a rescan, which starts the scan at the wallet's birth.
- **What it trusts.** The header chain: the chain with the most work, every header checked as
  above, from whichever peers sent it, one included. A peer that lies about a block is caught by
  its header, so a block peer can withhold blocks (the scan then waits) but not change them. What
  block mode cannot give is the second opinion the filter cross-check gives on top of the work: a
  client that reaches only one node sees the chain that node shows it.
- **Who it trusts.** A release pins its seeds: `src/pins.rs` lists, per network, a seed's DNS name or
  address and the identity fingerprint of its node ([P2P-16]; `LightConfig::pinned`). A connection to a
  pinned seed's address is made as a node makes one to its pinned `addnode`: the encrypted transport
  only (a peer that closes on the v2 hello is not dialled again on v1), `authreq` as the first message,
  and the peer's `auth`, a signature of this connection's session id by the key with that fingerprint,
  required before its `version`. Whoever else answers at the seed's names or address (another node, the
  seed's hosting network, whoever controls the DNS of the seed's domain, an attacker on the phone's
  network path such as a hostile Wi-Fi) is refused before the handshake ends: an attacker in the middle
  has a different session id with each side, so it cannot pass on the seed's signature. A pinned name
  pins the first four addresses it resolves to; these come from DNS, so they keep the
  one-connection-per-network-group rule, while an address the release pins itself is exempt from it,
  as `addnode` is. A pinned address matches in any form it is learnt in (`[::ffff:a.b.c.d]:port` is
  `a.b.c.d:port`), and pinned seeds are dialled first and kept. Every other peer (addresses peers
  announce, and any other node at the seeds' names) is used as before, unauthenticated.

  **What is pinned.** Main and the testnet each pin one seed server, the one machine behind
  `seed1.lataris.com`, `seed2.lataris.com` and `seed3.lataris.com` and the fixed seed address
  (`crates/ltr-p2p/src/seeds.rs`): main's node by `seed1.lataris.com` and `169.58.90.29:47333`, the
  testnet's node by `seed1.lataris.com` and `169.58.90.29:47433`, each with its own fingerprint. There
  is no other seed today: every seed name and the fixed seed are that server.

  **When the seed cannot prove its identity** (its key lost and a new one made, the encrypted transport
  broken on the phone's path, or someone else answering at its addresses), refusing it would leave the
  app with no peer at all, so no sync and no sending. After 60 s without any peer (the same wait as
  for the fixed seeds), a pinned address is dialled without its pin every other time: an ordinary
  unauthenticated peer, with the v1 fallback, never counted as authenticated. The client syncs from it
  and stays `Unverified`, which is no weaker than any other unauthenticated peer. The pinned dial goes
  on beside it (with the usual growing wait between attempts, and one slot above `max_peers` if the
  peers fill the limit), and once the seed proves its identity on a connection of its own the client
  is `Verified` again and the unauthenticated duplicate is closed. Whoever answers such an
  unauthenticated connection (perhaps a man in the middle) and misbehaves is dropped, never allowed to
  get the seed's address banned: a pinned dial is held back only by a ban the authenticated seed
  earned itself. The fallback to that address then waits a day, it is never made to an IP that is
  banned, and only a pinned dial takes the slot above the limit; a connection there that proved
  nothing leaves the pinned dial's wait as it is.

  `Status::trust` is `Verified` while a connected, authenticated pinned seed's newest block is on the
  header chain the client follows, and `Status::verified_height` is the highest such block; otherwise
  it is `Unverified` (no pinned seed connected, or the one connected shows another branch) and the
  client goes on syncing as before. Nothing the client checks or decides changes with it: the headers,
  the most-work rule, the scan checkpoint and the filter cross-check are the same, and an authenticated
  seed is one filter peer of one network group like any other, so it neither makes the cross-check
  alone nor settles a tie or outvotes anyone. What it changes is what the wallet says: the Android app
  shows a received payment (or block reward) as verified only at or below `verified_height`, and only
  while the wallet's last block is the light client's block at that height (a payment recorded on a
  branch the header chain has left reads as not verified until the wallet rolls back); otherwise as
  "Not yet verified" with its confirmations (docs/ANDROID.md, "Networks"). Sending and spending work
  either way.

  What can still deceive the client:
  - **The seed itself.** Its operator, its host, or whoever obtains its key (`p2pidentity.key` in the
    node's data folder, and any copy of it) is the seed: everything the next point describes is open
    to it, and the app shows `Verified`. Pinning replaces "whoever answers at the seed's address" with
    "whoever holds the seed's key"; it does not remove the trust in the seed.
  - **Anyone, while no pinned seed is authenticated**: the seed down or unreachable, cut off by the
    network the phone is on (an attacker in the path cannot pass as the seed, but can stop the
    connection), its identity check failing (above), or a build that pins no seed on its network. The
  client then has only unauthenticated
    peers, and a phone that reaches one node believes it. Above the scan checkpoint such a peer can
    show a chain of its own with valid proof of work: in the first days of main a block costs a few
    hundred thousand RandomX hashes, minutes of one laptop. On it, it can show a payment the network
    never saw, with as many confirmations as it mines blocks, and it can hide new blocks, or a block
    that spends the wallet's coins. Nor is a block the phone already holds safe: as the phone's only
    source, the peer can stop passing on the real chain's headers and out-mine its last few blocks
    from a fork below them, at that same cost per block, so a payment the phone saw on the real chain
    with a few confirmations can disappear again. Only a chain whose work since the fork beats what
    the phone holds does that, and the same holds for a fork below the scan checkpoint: the header
    chain follows a heavier chain wherever it forks (main sets no header checkpoint in the light
    client), and while it lacks the checkpoint block nothing new is decided from it, but the wallet,
    which compares its tip with the header chain first, rolls back to the fork, so every payment
    shown above the fork disappears until the real chain comes back. The phone cannot tell how many
    nodes it really reaches: whoever controls the seed's DNS or the phone's network path can answer
    with several addresses that are all theirs. The app says that it is in this state: "Not
    verified" in Settings, and every received payment "Not yet verified".
  - **Unauthenticated peers beside an authenticated seed.** They can still show a heavier branch with
    real proof of work, and the client follows it (the most work wins), but the seed's newest block is
    then not on it: the client is `Unverified` until the seed's chain is the client's again. A block
    above the seed's newest is never counted as verified, so a payment in blocks the seed has not
    shown reads "Not yet verified" whatever its confirmations. They can withhold blocks, filters or
    filter headers and so slow the scan, as before.

  The rule for users: a payment the Android app shows as "Not yet verified" is not final; for anything
  of value, check it on the block explorer or on a full node. A verified payment is as final as its
  confirmations on the chain the seed follows. The release check `main_pins_at_least_one_seed`
  (`tests/main_network.rs`, ignored in ordinary runs, run by `release-android.yml` before the APKs are
  built) fails if main's list (`MAIN_PINNED_SEEDS`) is ever emptied: an app built from such a tree
  would authenticate no node and always be `Unverified`. Apps built before pinned seeds existed
  authenticate no node and do not show the state at all.

  **Reading a seed's fingerprint.** A node creates its identity key at its first start,
  `<datadir>/<network>/p2pidentity.key` (32 bytes, mode 0600; on a seed provisioned by the deploy kit,
  `/var/lib/lataris/main/p2pidentity.key` for main), logs its fingerprint at every start (`p2p identity
  fingerprint=…`), and shows it as `p2p_fingerprint` in `getnetworkinfo`. On the seed server, as root:
  ```sh
  . /etc/lataris/node-rpc.env
  lataris-cli --network main --rpcuser "$LTR_RPCUSER" --rpcpassword "$LTR_RPCPASSWORD" getnetworkinfo | grep p2p_fingerprint
  journalctl -u lataris-node -o cat | grep 'p2p identity' | tail -1     # the same value, from the log
  ```
  The 64 hex digits go into `MAIN_PINNED_SEEDS` twice: with the seed's name (`seed1.lataris.com`) and
  with its fixed address (`169.58.90.29:47333`, `crates/ltr-p2p/src/seeds.rs`), so that it is
  authenticated when DNS fails too. Pin a name only to the server it points at: a name later moved to
  another server needs that server's fingerprint in a new release, and an old app then refuses that
  server as authenticated (with no other seed, it uses it unauthenticated after a minute without a
  peer, above). The key must not change: a seed that loses `p2pidentity.key` gets a new identity at
  its next start and every app that pins the old one refuses it as authenticated until a release pins
  the new one. The deploy kit's weekly snapshot keeps the key (for main the only copy; the testnet's
  is also in its secrets archive), and `lataris-restore` puts it back (contrib/deploy/README.md, "Backups"; docs/INCIDENT_RESPONSE.md). The
  testnet node's fingerprint (`--network devnet`, its own key) goes into `TESTNET_PINNED_SEEDS` the
  same way.
- **The scan checkpoint.** That is why on main nothing
  is decided, in either mode, until the header chain holds the scan checkpoint, main's block 640
  (`aeec757434c4a2c58dab2ff3489a7f4dd14f7b20f51aa63fc214aead2b4e66f7`, chain work `0x064af806`), and
  has at least its work (`LightConfig::scan_checkpoint`, set in this crate, not in the consensus
  rules). Nothing is decided from a chain that does not hold that block, however heavy; it does not
  keep the header chain from following such a chain, and a wallet then rolls back to the fork
  (above).
  The testnet and regtest have no scan checkpoint. `Status::scan` says which mode is in use, or
  why the scan waits (`WaitingForFilterPeers`, `WaitingForCheckpoint`).
- **What it costs.** Every block from where the scan starts, in order: at most 8 fetched ahead of
  the scan, and, while the wallet is reading blocks behind the scan, at most half the block cache
  (`LightConfig::block_cache_bytes`; 16 MiB in the app, so 8 MiB) kept ahead of the last block it
  read. A wallet that reads nothing (it waits for heights above its own tip) holds nothing back:
  the cache drops the oldest blocks, and one the wallet asks for later is fetched and checked
  again. Beyond that, nothing is kept but the runs of heights decided. Main's blocks are about 240 bytes today (a coinbase alone), so reading from height 0 is
  about 175 kB at height 725. At 1 MB blocks it would be 1.44 GB for each day of the chain, about
  43 GB for a month and 526 GB for a year of one-minute blocks, where filter mode downloads a
  filter per block and only the blocks that concern the wallet: block mode is for a network with
  too few filter servers, not the normal way. After a restart the scan normally starts at the
  wallet's next height, so only the blocks since its last sync are fetched again; from ten blocks
  below the wallet's birth while a swap is open (above); and from the first block only when the
  scan has already gone past the wallet's next height before the wallet gives it.
- **Privacy.** Every block from where the scan starts is fetched, so the peer learns nothing from
  which ones, but it does learn where the scan starts: after a restart, the height after the
  wallet's tip, which tells it when the wallet last synced. With one filter peer connected,
  heights below the filter headers cross-checked earlier (with two filter peers) are still decided
  by filters, and there only the matching blocks are fetched, as in filter mode: the peer then
  learns that those blocks may concern the wallet.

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
   Pinned seeds (`LightConfig::pinned`) come before all of these and are kept like `addnode`; a pinned
   name is looked up before the DNS seeds. A connection that was already open to one of its addresses
   (from the address book, before the name resolved) proved nothing and never counts for
   `Status::trust`: the pinned dial is made beside it, and the old connection is closed once the seed
   proves itself.
   A handshake must finish within 30 s in all, however the peer paces it. Each connection offers the encrypted transport first and falls back to v1 when
   the peer closes on the v2 hello ([P2P-14]), except a pinned seed's, which must prove its identity
   first ([P2P-16], "Who it trusts"). The client sends `version` with no services, not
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
6. **Blocks.** A matching height's block is fetched at once (`getdata`) and checked. In block mode
   every height's block is, in order (above).
7. **Broadcasts.** A transaction goes to two peers, or to one when only two are connected, so that
   another can confirm it: it counts as confirmed when a peer it was not sent to announces it
   (`inv`), or, after 10 s without that, serves it when asked (`getdata`). Until it is seen in a
   block it is sent again every ten minutes: a peer may have dropped it from its mempool. A swap's
   stuck claim, refund or lock is sent again at once to every connected peer (`Light::rebroadcast`,
   docs/SWAPS.md, "Fees of the Lataris side"): the two a first send reached may never relay it.

Bans last 24 hours and apply to the peer's IP address on any port (a local address, as in tests,
with its port). A peer that does not answer is dropped from the step it was part of, never banned;
after three missed answers it is disconnected. Nothing is decided for the wallet until the header
chain has at least the network's `minimum_chain_work` (`LightConfig::min_chain_work`), so a client
cut off from honest peers from the start is not shown a cheap chain.

## The main network

The client runs on main as on the testnet; only the network's parameters differ (`LightConfig::new(Network::Main, dir)`):
the DNS seeds `seed1.lataris.com`, `seed2.lataris.com` and `seed3.lataris.com`, dialled on main's own P2P port (47333)
with main's magic, so a node of another network is never a peer; the seed server's own address on port 47333 as the fixed
seed; the launch block as the first header
(hash `83826e4b…de06`, [GENESIS.md](GENESIS.md)); and main's RandomX key schedule ([POW-2]: a key every 4,096 blocks,
announced 128 ahead, against the testnet's 2,048 and 64), which the header walk (`SeedTracker`) and the proof-of-work
check follow. **Main has no light checkpoint** (`Params::light_checkpoint` is `None`), **and its minimum chain work
is that of block 2,500** (`Params::minimum_chain_work`): only genesis is trusted, every header above it is checked as above (the window, the last day, samples), a
chain needs no checkpoint to pass through, `Status::verification` is `Verified` (a release with no checkpoint is never
stale), and the wallet is shown the chain once the header chain has that much work. A later release can add a
checkpoint from main's own chain and raise `minimum_chain_work` to a more recent block's work; both are per release, so an old app is
told to update by `NotVerifiedEnough`, never by a different chain. Apart from these, the light client has a checkpoint of its
own on main, the scan checkpoint (block 640, above, "Block mode"): it decides nothing for the wallet until the header chain
holds that block with its work. Main's pinned seeds are `MAIN_PINNED_SEEDS` in `src/pins.rs` ("Who it trusts"). A header file or filter-header file of one network is
never opened as another's (its file header carries the network's magic), so the app keeps one folder per network
(`light/main/`, `light/devnet/`). `crates/ltr-light/tests/main_network.rs` holds these facts as tests.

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
let mut cfg = LightConfig::new(Network::Main, files_dir.join("light").join("main")); // or Devnet, the testnet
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
  `caught_up` holds when every height up to a tip less than a day old is decided, the tip by
  this run's scan (a height borrowed from the wallet's stored progress after a restart never
  ends a restore's first scan or a rescan), and, in filter
  mode, every header has its filter header verified with at least two filter peers connected and no
  conflict (in block mode the blocks were checked). `tip_height` waits (up to a minute) for a first
  decided height, or gives the header tip while the scan starts above it (nothing to decide
  until the chain reaches the start); it is never above the header tip, so a wallet whose own
  tip is above the header chain (the light client's files lost, the wallet kept) rolls back to
  the header chain and syncs again as headers arrive, rather than asking again and again for a
  height with no header. The wallet's background sync calls it. In block mode a height that was decided by
  its block comes as that block.
- **Mempool:** the client's own broadcasts not yet seen in a block, while a peer they were not
  sent to has shown it holds them, or for 10 minutes after sending (a light client hears of no
  refusal). Incoming payments are seen from their first confirmation: the client does not watch
  the mempool.
- **`NodeApi`** (`LightNode`): `broadcast` sends to two peers (one when only two are connected)
  and returns once a peer has it; `rebroadcast` sends to every connected peer; `fee_rate` is the wallet service's estimate (below, "Fee rates"),
  or the relay policy minimum, 1 unit/vB, on a `LightNode::new` without one, since there is no
  mempool to estimate from; a payment that waits too long is sped up with `bumpfee`
  (replace-by-fee); `mempool_entry` is `None` (a light client never sees the coins a transaction
  spends, so never its fee: `cpfp` needs a node); `known_height`, a new wallet's birth height, is
  the last decided height (never above the header tip), held to what backs it, or none, answered
  at once, so `createwallet` never waits for the network. In filter mode that is the decided
  height itself: every height up to it has a filter header peers in two network groups agreed on.
  In block mode it is at most the scan checkpoint's height (640 on main), or the verified filter
  headers' if they are higher: above both, the blocks may come from one peer, which could show a
  chain of cheap valid work running a couple of hours past the real tip, and a wallet born above
  the real tip would never scan the real blocks below its birth. On a network without a scan
  checkpoint, a wallet made in block mode is born at 0. With nothing decided yet the wallet is
  also born at 0 and only scans more (the header tip alone is not used, since one peer can show
  it); `best_block_hash` and `header` come from the
  header chain (the last 50,000 blocks by hash); `follow_events` sends `block` whenever the tip or
  the scanned height moves.
- **Confirmations:** `LightNode::payment_state(height)` (`PaymentState::of`) counts a payment from
  1 confirmation (about a minute on main, half that on the testnet's 30 s blocks) and calls it confirmed from
  `LightConfig::confirmed_at` (3) on. Whether a pinned seed backs the block is `Status::trust` and
  `Status::verified_height` ("Who it trusts"); `Light::peers` lists the peers, each with its network group
  and whether it is authenticated. The Android app shows both (docs/ANDROID.md, "Networks").

**Fee rates** (`src/fees.rs`, `LightNode::with_fees`). The light client sees no mempool, so it asks the wallet
service the browser wallet uses (`ltr-explorer`'s `GET /api/wallet/v1/fees`, [EXPLORER.md](EXPLORER.md)) over
HTTPS, through a fetch its host gives (the Android app gives `ltr-swap`'s HTTPS-only client). Its answer
`{estimated, floor, fast, normal, slow}` is read as the browser wallet reads it (targets up to 2 blocks: `fast`;
up to 6: `normal`; beyond: `slow`) and bounded: never below the relay floor (1 unit/vB, or the service's own
`floor` when higher) and never above a ceiling, the wallet's own cap of 100 units/vB
(`ltr_wallet::DEFAULT_MAX_FEE_RATE`, [ECONOMICS.md](ECONOMICS.md)), at which a claim of a swap's tree leaf
(about 1,600 vB) costs about 0.0016 LTR. With several services named, each answer is bounded and the highest is
used: a rate too low is what endangers a swap's deadlines, and a rate too high is held to the ceiling, so no
one service can raise fees above it. An answer is kept for 60 s (the service keeps its own for 30 s). When no
service answers (unreachable, a garbled answer, or none named, as on regtest), the rate is ten times the floor,
10 units/vB, with a warning in the log, and the services are asked again after 20 s, not on every call. No caller
waits for a service: the services are asked in the background (at once from `LightNode::with_fees`, then whenever
the answer has expired), one refresh at a time, each service in parallel, given 5 s together; meanwhile a caller
gets the answer held, even one just expired, or the fallback, and an answer later than 5 s is dropped (review F,
L2). A swap's Lataris side takes this rate: the lock's funding and the claim and refund leaf spends
(`tests/swap_fees.rs`).

**Through Tor** (`LightConfig::proxy`, default `None`). With a SOCKS5 proxy set, such as Tor's or Orbot's
`127.0.0.1:9050`, every connection the client makes goes through it ([P2P-21]), with the node's SOCKS5 code
(`ltr_p2p::socks5::connect_blocking`): an IP address is asked of the proxy as it is, an onion service by its name
([P2P-22]), and each connection, the v1 reconnect after a refused v2 hello included, sends fresh random credentials,
so Tor puts it on a circuit of its own and no two peers are seen on one circuit. No name is looked up on the device:
DNS seeds and pinned seeds given by DNS name are skipped (a lookup would leave outside the proxy and tell the resolver
that the device runs a Lataris wallet), so the client starts from pinned addresses, `connect`/`addnode` and the fixed
seeds. A proxy that is off, or a program there that is no such proxy, is an error and never a direct connection: no
peer is reached, `Light::proxy_error` gives the reason (`no SOCKS5 proxy answers at …`) for the app to show, and it is
empty again once the proxy answers. A pinned seed may be an onion name (`name.onion` or `name.onion:port`,
`PinnedSeed::onion`): it is known by its internal address, dialled by name through the proxy, and must prove its
node's identity as any pinned seed must; without a proxy it is not dialled at all. Onion peers given in `connect` or
`addnode` are listed in `LightConfig::overlays`, by their `Overlay`, and given by their internal addresses. Nothing
else changes: the filter headers are cross-checked across `min_filter_peers` peers of distinct network groups exactly
as without a proxy (`tests/regtest.rs`, `the_filter_header_cross_check_runs_unchanged_through_a_proxy`). Onion names
cost nothing to make, so all onion services together are one network group: however many agree, they count as one peer
in the cross-check, and a peer of another group must agree with them (a ban still names one onion service). A client
that reaches onion services only reads whole blocks (block mode). What the host app fetches itself, such as a fee source, is not the client's: an app that sets `proxy` must send that through
the proxy too. Tor hides the device's IP address from its peers and its peers from the network it is on; it does not
hide what the client asks for (filters and the blocks it fetches), and an unauthenticated peer reached through a Tor
exit can be the exit itself (THREAT_MODEL.md).

*One exit can be both filter peers.* The cross-check counts peers by network group, from the address the client asked
for. A Tor exit answers for whatever address it is asked for, and two circuits can leave by the same exit. So one exit
that carries both circuits can play both unauthenticated clearnet filter peers, of two groups, and make them agree on
false filter headers: filters that leave out a payment to the wallet or a spend from it. It cannot forge the chain
itself, whose proof of work the client checks. What helps is a pinned seed ([P2P-16]): it proves its identity through
the exit, and an exit cannot take its place. An onion peer helps too, since no exit is on the way to it. No release has
listed an onion seed yet, so a client through Tor reaches the clearnet seeds through Tor exits.

`ltr-light` depends on `ltr-p2p` without its `node` feature: `cargo tree -p ltr-light -e normal`
lists no `ltr-node`, `ltr-chain`, `ltr-mempool` or `ltr-storage`.

## Header-only mode (the miner)

The Lataris Miner app mines solo over the light client ([`crates/ltr-light-miner`](../crates/ltr-light-miner/README.md)),
which needs the chain's tip and nothing a wallet needs:

- **`LightConfig::headers_only`** follows the header chain only: no filter headers, filters or blocks are asked for,
  and nothing is scanned. The headers are checked as above (the window, the last day, samples, and every header of a
  heavier fork), and the scan checkpoint still has to be reached on main.
- **`Light::next_block`** (`NextBlock`) gives what the header chain demands of the tip's child, from the same walk
  that checks each incoming header: its height and parent, `bits` (ASERT from the anchor, [DIFF-1]), the median time
  past it must exceed ([BLK-7]), its RandomX key and the next one ([POW-2]). `Light::best_peer_height` gives the highest
  height among the peers, so a miner waits until the header chain has caught up: a peer's `version` height counts only
  until it has sent all the headers it has, and from then on only the heights it has shown, so a peer that claims a
  height it never serves holds no one back.
- **`Light::submit_block`** sends a block only if it builds on the header tip at that moment, and only to the peers
  whose newest shown block is that tip (its hash, not only its height: a peer that showed another block at the same
  height is skipped), each followed by `getheaders`; it returns how many peers it went to. When no peer has shown the
  tip yet, the block waits and goes to the first peer that does, as long as it still builds on the tip. A node takes an
  unrequested block that adds work ([P2P-5]) and does not announce it back to its sender, so its header comes back in
  the answer and the header tip moves to it. A block with less work than the node's tip would cost the miner
  misbehaviour points; one with exactly its work is dropped without a score.
- **`Light::clock_offset`** gives the device's clock minus the median of the peers' clocks (from their `version`
  messages). Headers more than 2 hours ahead of the device's clock are refused ([BLK-8]), and nodes refuse a block more
  than 2 hours ahead of theirs, so the miner stops hashing (`clock_wrong`) while the device's clock is more than 100
  minutes off.

## Testing

- Unit tests beside each module, and `src/engine_tests.rs`: the engine against simulated peers that
  serve a synthetic regtest chain, honest or lying (wrong filter headers, an impossible filter, a
  plausible alternative, a block that does not match its header, a block off the chain), silent,
  or without filters; block mode with one filter peer and with none, the switch both ways, a
  reorganisation in block mode, and the scan checkpoint.
- `tests/regtest.rs` and `tests/service.rs`: against real `latarisd --blockfilterindex` nodes
  started by the test (`one_node_is_enough_to_receive_and_spend_from_whole_blocks`: one node, block
  mode, a restored wallet receives and spends); `service.rs` runs the wallet service's methods over `LightNode` (create,
  receive, confirmations, send, events, restore from the words). Build the node first:
  `cargo build -p latarisd && cargo test -p ltr-light` (or set `LATARISD` to the binary).
- Pinned seeds: `conn.rs` (the right key, another node, a man in the middle whose signature is for
  another session id, `version` before `auth`, a forced v1), `driver.rs` (a peer at a pinned seed's
  address with another identity is never a peer, the test first written against the code without
  pins; the right identity is authenticated and `Verified`; an unpinned peer leaves it `Unverified`),
  `engine_tests.rs` (no seed, a seed behind the tip, a heavier branch the seed does not follow and the
  way back to the seed's chain, the cross-check and a tie unchanged with an authenticated seed, the
  dial without the pin after a minute with no peer, a connection opened before its address was pinned,
  four addresses per pinned name under the group rule, the IPv4-mapped form), and in `tests/regtest.rs` a real
  `latarisd` pinned by its `getnetworkinfo` fingerprint, and pinned wrong.
- Through a proxy: `driver.rs` (every route goes through the proxy, an onion only by its name and never
  without a proxy; a whole client with seeds, DNS seeds, `connect`, `addnode`, known addresses and pins, whose
  addresses are listeners of the test and whose resolver counts: without a proxy the listeners are reached and the
  names looked up, with one nothing arrives at them and no name is looked up, each connection has credentials of its
  own, and with the proxy off the same holds and `proxy_error` names it), `addrbook.rs` (any number of onion services
  is one network group), `pins.rs` (an onion pin is a literal, never looked up), `ltr_p2p::socks5` (the bytes sent,
  an onion by name with fresh credentials, refusals and a silent proxy), and in `tests/regtest.rs` the
  filter-header cross-check, the same function as without a proxy, through a SOCKS5 stand-in that reaches one
  of the honest nodes only as an onion service: every connection goes through it with credentials of its own,
  the liar takes no connection that did not, and the liar is banned in both cases as before.
- Every test that opens a socket has a hard deadline (30 s for the unit tests, 300 s for each
  functional test, which then stops the nodes it started), so a hang fails at once instead of
  holding the shared build lock.
