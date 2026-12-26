# Architecture

Dependencies point downward only. Lower crates never depend on higher ones.

```
 bins:  latarisd (+ lataris-cli)   ltr-wallet-cli   ltr-walletd   ltr-miner   ltr-explorer
           │                                │             │            │           │
        ltr-rpc ── ltr-p2p                     └── ltr-wallet ┘         (RPC client only)
                                       (ltr-walletd also uses ltr-rpc's client, framing and auth)
           │          │                             │
           └─ ltr-node ┘  (chainstate + mempool under one lock)
                 │                                  │
           ltr-mempool ── ltr-chain                   │
                        │                           │
            ltr-storage  ltr-consensus                │
                  │        │                        │
                  └── ltr-primitives ────────────────┘
                           │
                       ltr-crypto
```

| Crate | Owns | SPEC |
|---|---|---|
| `ltr-crypto` | tagged SHA-256, SHA256d, merkle roots, ML-DSA-65 keys/sign/verify | §1, §5 [SIG-2..4] |
| `ltr-primitives` | encoding, Amount, Transaction, Block, OutputLock, addresses, sighash | §2–§5 |
| `ltr-consensus` | network params, genesis, ASERT, subsidy, context-free and contextual validation | §6 |
| `ltr-storage` | block/undo files (pruning deletes the oldest), redb index, UTXO store, and a second UTXO set for a snapshot chainstate (staged, promoted or dropped in one transaction); checksums on every stored value, containment of redb panics, the damage record (`integrity.rs`) | ADR 0007, §8 [CHAIN-5], [CHAIN-6], [CHAIN-7] |
| `ltr-chain` | chainstate: header tree, best chain, connect/disconnect, reorg, UTXO cache, pruning; UTXO snapshot files (`snapshot.rs`) and the snapshot chainstate with its background validation (`chainstate/assume.rs`) | §6 [CHAIN-1], §8 [CHAIN-5], [CHAIN-6] |
| `ltr-mempool` | admission, ancestor fee-rate ordering, RBF, eviction, fee estimation | §8 |
| `ltr-node` | chainstate + mempool kept consistent, block templates, node events, mempool file, data-directory lock | §8 [POL-9] |
| `ltr-p2p` | wire format and framing (v1), the encrypted v2 transport (`transport.rs`: ML-KEM-768 + X25519 handshake, ChaCha20-Poly1305 packets), address manager (`peers.dat`), anchors (`anchors.dat`), the node's identity and pinned-peer authentication (`identity.rs`, `p2pidentity.key`), ban list (`banlist.dat`), the P2P service: handshake, headers-first sync, block download, wtxid relay with orphans, addr gossip, misbehaviour scoring, connection and rate limits | §7 |
| `ltr-rpc` | the node's JSON-RPC 2.0, REST and server-sent events; shared JSON-RPC framing, cookie auth and the blocking client used by both CLIs and `ltr-walletd` | `docs/RPC.md` |
| `ltr-wallet` | mnemonic, key derivation, wallet file, coin selection, PSLT, key pool, transaction tracking and balances (`wallet.redb`), chain following through the `ChainSource` trait | §9, ADR 0008 |
| `ltr-walletd` (bin package) | wallet service: node client (`ChainSource` over RPC), sync thread, wallet API; `ltr-wallet-cli` | `docs/WALLET.md` |
| `ltr-walletd` web side | browser sessions, CSRF and Host checks, method allowlist; serves `apps/wallet-web` | `docs/WALLET.md` |
| `ltr-miner` (bin package) | standalone miner: `getblocktemplate` long-poll, extranonce rolling, multi-threaded nonce search; with `--p2pool` a node of the share chain in the same process (test network) | §6, `docs/DEVNET.md`, `docs/P2POOL.md` |
| `ltr-explorer` (bin package) | explorer index (its own redb) following a node over RPC; JSON API and server-sent events; serves `apps/explorer-web` | `docs/EXPLORER.md` |
| `fuzz/` (own workspace, nightly) | cargo-fuzz targets for every decoder and P2P message, seed corpus | `docs/FUZZING.md` |
| `benches/` (`ltr-benches`) | criterion benchmarks: ML-DSA, hashing, block connection | `docs/BENCHMARKS.md` |

## Storage integrity ([CHAIN-7])
The chain's data directory holds `chain.redb` (block index, UTXO sets, metadata) and the append-only
`blocks/blk*.dat` and `blocks/rev*.dat`. What guards them, and what happens when a guard fires:
- **Values.** `ChainDb` stores every value as `value ‖ CRC32C(tag ‖ key length ‖ key ‖ value)`
  (`ltr-storage/src/integrity.rs`, `seal`/`unseal`) and checks it on every read, including the full scans of
  `gettxoutsetinfo`, `dumptxoutset` and background validation. The key is inside the checksum, so a value
  read under another key than its own fails: a full scan finds a value whose key byte flipped. A lookup of
  the coin's real key does not: it finds nothing, and redb verifies its page checksums only at open, never
  on a lookup. So "absent" is not trusted on its own where it decides something for good: before a block
  is marked invalid for a missing input or an output overwrite read from the database (and before
  background validation rejects a snapshot for one), `ChainDb::verify_coin_lookup` reads the whole set in
  one transaction (every value against its key, keys strictly increasing, as many as redb counts, and the
  coin found by the scan exactly when the lookup finds it). A mismatch is damage, not a verdict on the
  block. It costs a full read of the set (390 ms for 1 million coins, warm cache) and runs only for such
  blocks, which must carry valid proof of work to be connected at all. The chainstate also checks that each
  block-index entry is stored under its own hash. The cost per value is one CRC32C over each value read or
  written (a coin is about 60 to 110 bytes; seal and unseal of a 100-byte value: 434 ns). Measured
  on the reference machine of `docs/BENCHMARKS.md` with `cargo test -p ltr-storage --release -- --ignored
  --nocapture integrity_costs`; a before-and-after connect benchmark is not measured.
- **The file.** `ChainDb::open_with` runs redb's `check_integrity`, which verifies redb's page checksums
  over the whole file (redb verifies them on its own only after an unclean shutdown). Damage in a live page
  is found at start even if nothing would read that value for months. If redb repairs the file (falls back
  to its previous commit), the chainstate starts from that older, consistent state and connects the later
  blocks again; the warning is logged. A repair can undo the index write of a pruning whose files were
  then deleted, so every start checks that each block and undo file the index points into exists
  (`Chainstate::verify_files`); missing files are damage. The check reads the whole file once per start,
  so its cost grows with the UTXO set: 10 ms for 100,000 coins (17 MiB) and 87 ms for 1 million (147 MiB),
  warm page cache, on the same machine. Cold, it is bound by the disk's read speed: a multi-GB
  `chain.redb` on an SD card can take minutes before RPC answers. The node logs the file's size before the
  check and its duration after it; a check only after an unclean shutdown is not implemented.
- **Format.** Storage format 2 (`META_VERSION`). A format 1 database is migrated in one write transaction
  when it opens (every value sealed; the whole set is held in memory once, fine at today's sizes). The
  version is the one value without a checksum, so an unknown small number (3 to 16) is refused as either a
  newer release's format or a damaged value, and the message says both; any other value (0, larger, not 4
  bytes) is damage.
- **Block and undo files.** Each record has a header (network magic, length, FNV-1a checksum); a record
  that fails it, or that the file ends inside (a torn append), is `StorageError::Corrupt`. At start the
  chainstate reads back the newest 6 blocks of the active chain and the blocks behind the newest 6 records
  of the block and of the undo files (side branches included), and checks each against its index entry:
  header, merkle roots, transaction count, undo coins per spent input (`Chainstate::verify_recent`). A
  torn record a real crash leaves is never referenced (records are synced before the index points at
  them, and a new file's directory entry is synced too), so one that is referenced is damage. A file that
  cannot be read for another reason (its permissions, too many open files) is an I/O error naming it, not
  damage.
- **Failed writes.** Whatever call fails while blocks are connected, disconnected, marked or pruned, the UTXO
  set in memory stays that of the tip in memory, and the one on disk that of the stored best block. The order
  that gives this: read and check, write the undo record, write the index entry, and only then change memory
  (`Chainstate::connect`); the pending UTXO changes are dropped only after the transaction that holds them and
  the best block has succeeded (`Chainstate::flush`); a reorganisation that stops half way leaves a shorter
  chain that is whole, and the next call goes on from it. redb takes no write after a failed one until the file
  is opened again, and then shows the state before the failed transaction or after it, never a part (a test
  in `ltr-storage` fails each file access of a transaction in turn). `Node::shutdown` does not write the
  chainstate after a fatal error. The tests in `chainstate/fault_tests.rs` fail every storage call of each
  operation in turn and compare the whole set with one computed from the blocks alone.
- **`invalidateblock`.** The marks on the block and its descendants, the UTXO changes of leaving it and the new
  best block are one transaction. If the stored active chain has a block marked invalid, the start moves it back
  below that block first (`Chainstate::leave_failed_tip`).
- **What an index entry derives from its parent.** Chain work and the mark "an ancestor is invalid" are computed
  again for every entry at each start (`Chainstate::rederived`), and entries that differ are written back in one
  transaction. The storage format is unchanged.
- **Blocks from before an upgrade ([CHAIN-8]).** `Chainstate::judge_again` (`chainstate/judge.rs`) runs in
  `Chainstate::open`, so nobody waits for the node's lock meanwhile, and RPC answers only after it, as after the
  other checks at start. It reads each block and its undo data once and disconnects nothing until it has found
  an invalid block; progress is logged every 5 s. The storage format is unchanged: older releases ignore the
  record and keep the status bit.
- **The newest blocks' coins.** Each start checks that the UTXO set holds what the newest 6 blocks below its best
  block created and did not spend, and nothing they spent (`Chainstate::verify_recent_coins`), at
  most about 28,000 lookups with full blocks. A difference further down is not looked for: `docs/NODE.md` says how an
  operator compares the whole set with another node's.
- **Panics.** Every call into redb runs inside `ltr_storage::contain`, which catches a panic and returns
  `StorageError::Corrupt` naming the database (`Store`) and what was being done. `latarisd` installs
  `install_panic_hook` first thing: inside `contain` it keeps the message for the error instead of
  printing a backtrace; in a build with `panic = "abort"` (the release profile), where nothing can be
  caught, it writes the error to stderr with that database's remedy (for `chain.redb` the reindex,
  `REINDEX_NEEDED`, which names `indexes/` too; for an index, deleting that index only) and exits with
  status 1. Closing each database (`chain.redb` and both indexes) is contained too. The P2P
  message-handler thread runs inside `catch_unwind` as well: any other panic there stops the node instead
  of leaving RPC up with P2P dead.
- **What the node does.** `ChainDb` and both `FlatFiles` share one `Damage` per data directory. The first
  damage reported (by any thread: RPC, P2P, mempool, an index, background validation) wakes
  `Node::fatal`; the daemon stops RPC, P2P and the indexes, and exits with status 1 after logging "stored
  data is damaged (...); reindex needed". From the moment damage is reported, `ChainDb` refuses every
  write and the block files refuse appends and deletions, whichever thread asks (a block a peer sends
  during the shutdown grace included), and the final flush is skipped. A start on damaged data fails the
  same way, and the message says to start once with `--reindex`.
- **Reindex.** `--reindex` (`ltr_chain::reindex`, run by `Node::open` under the data directory's lock)
  builds a new `chain.redb` from the block files in `reindex/`, beside the old state: the block files are
  hard-linked there (the newest copied, since it is appended to; a failed link or a symlinked `blocks/`
  refuses the reindex instead of copying every file), `ltr_storage::RecordScan` reads every record in
  order against its header (after bytes that are not a record it searches forward for the next good
  record, since appends after a torn write go after the torn bytes), and each block goes through the
  same validation as a peer's block, with no use of the old database. A rebuilt tip with less work than
  the best block the old index validated is refused (`ReindexError::LessWork`, the rebuild deleted);
  moving `chain.redb` out of the data directory accepts it. A marker file then makes the result the one kept, and `indexes/`,
  `chain.redb` and `blocks/` are swapped by single renames that `Chainstate::open` finishes after a crash
  (`finish_pending`); before the marker the old state is never written. The old database is read only
  to refuse a node that pruned or runs on an unvalidated UTXO snapshot, and for that best validated block (read-only, redb's integrity check
  on, so damage is an error, not a panic); with `--prune` the reindex is refused outright. For those the
  remedy stays a new sync from peers. Not done: the reindex is not optimised for a long chain (each block
  costs index writes and an fsync of its undo record, as during a sync), it needs free disk for the
  new undo data and a copy of the newest block file, and `blocks/` on the data directory's filesystem
  (one with hard links). Not tested: a real cross-filesystem link failure (the test injects it). An index left next to a new chain (its last block
  unknown to the chain) empties itself and is built again from genesis. Damage in an index's own file stops the node
  with a message to delete that index, not the chain.
- **Not covered.** The transaction and filter indexes (`indexes/*.redb`) have panic containment (a panic
  there stops the node too) but no value checksums and no check at open: consensus never reads them. Undo records are bound to their
  block through the checksummed index entry (its position and length), not by a hash inside the record.
  Older blocks are checked when read, not at start. A damaged page pointer that leads a lookup to an old,
  freed page of `chain.redb` can return a coin that was spent, with a valid checksum: nothing finds that
  before the next start's page-checksum check (a UTXO-set commitment checked at start is not
  implemented). None of this is a security boundary against someone who can write to the data
  directory.

## UTXO snapshots ([CHAIN-6])
`dumptxoutset` streams the active UTXO set from one redb read into `<path>.incomplete`, then renames it.
`loadtxoutset` checks the file's header against the release's table of trusted snapshots
(`Params::assume_utxo`, empty on every network today), streams the coins into the `snapshot_coins`
table while hashing them, and only when the hash matches commits the `snapshot` record: from then on the
one `Chainstate` holds two chainstates over one block index and one set of block files. The fields it
always had (active chain, UTXO cache, chain selection) are the **snapshot chainstate**, reading
`snapshot_coins`; its chain runs through the base block, whose ancestors may have no data, and never moves
below it. A `Background` value is the **validated chainstate**: the `coins` table and a tip that climbs the
base's ancestors. `Chainstate::background_step` connects the next stored ancestors on it (with undo data),
and `Node::run_background_validation` calls it on its own thread, 64 blocks per hold of the node lock.
`missing_blocks` lists the blocks above the base first, then the ancestors background validation needs
(within 1,024 of its tip). At the base, the `coins` set is hashed: equal to the snapshot, the tables are
swapped in one transaction (`snapshot_coins` becomes `coins`) and the `Background` goes; different, the
snapshot table and record go, the base is written to `snapshot_rejected`, and the chainstate reloads from
disk as a plain validated node, which reconnects the stored blocks above the old base; the node stops with
the error. Every step is either one redb transaction or redone from the last flush after a crash. Not done
yet: dumping the UTXO set as it was at a past height, reading the file without holding the node lock, and
block download for background validation once the snapshot chainstate has caught up with its
peers: the P2P scheduler only asks peers with more work than the tip, so it does not yet call
`Chainstate::background_blocks_wanted`, which lists those blocks without a better chain to follow.

## The P2P service
Sockets run on tokio: one reader and one writer task per connection, plus the listener and
outbound dials. Every protocol decision is made on a single **message-handler thread** that owns
all peer state (`ltr-p2p/src/handler.rs`). The I/O tasks hand it `Event`s over a channel, one at a
time, so peer state needs no locks and the handler calls the node (`submit_headers`,
`submit_block`, `submit_tx`) directly. Node events (blocks connected or disconnected, transactions
added) are forwarded to the same thread, which turns them into announcements. RPC network methods
run as closures on that thread too (`P2p::query`).

Each connection's task first negotiates its transport ([P2P-14], `ltr-p2p/src/io.rs`). Outbound, it sends a v2
`hello`; if the peer closes without answering, it connects again and speaks v1. Inbound, it reads 16 bytes:
the magic and `v2transport` start a v2 handshake, and anything else after the magic is a v1 frame header,
handed on to the v1 reader. The handler learns the outcome from an `Event::Transport` and never sees packets:
it sends and receives v1 frames, and the writer seals them on v2.

Back-pressure follows [P2P-11]. Each peer's reader pauses while more than 8 MiB it sent is still
unprocessed. `getdata` is served only while that peer's send queue is under 8 MiB. A peer whose
send queue passes 64 MiB is dropped.

Discouragement is by IP. The tests run misbehaving peers from 127.0.0.2 and 127.0.0.3, so that
banning them never touches the honest nodes on 127.0.0.1.

## The miner
`ltr-miner` is an RPC client only: it never links the node. (`--p2pool` adds the share chain's node, `crates/ltr-p2pool`, which is an RPC client of the Lataris node as well.) Its threads:
- a **template thread** that keeps one `getblocktemplate` long-poll open (`docs/RPC.md`) and installs
  every new template as the current *job*, marking the old one stale;
- **worker threads** (`--threads`, default all CPUs). Each puts `tag ‖ worker index ‖ extranonce` in
  its coinbase witness, so every worker hashes a different header: the witness feeds the header's
  witness root. Header bytes 0..64 (version, prev hash, half the merkle root) are fixed per job, so
  their SHA-256 compression is done once (the *midstate*); each nonce then costs three compressions.
  The time is refreshed every 65,536 nonces (never below `mintime`); after 2^32 nonces a worker
  rolls its extranonce: new coinbase, new witness root, fresh nonce space;
- the **calling thread**, which submits solutions (`submitblock`) and logs the hash rate.

A worker that solves a block marks the job stale, so every worker stops at once. The node's answer
to the submission also answers the long-poll, and the next template arrives in the same
millisecond. `ltr-miner --bench N` measures the hash rate for N seconds without a node.

## Transaction index
With `--txindex` the node keeps `indexes/txindex.redb`: txid → block hash, plus the last block it covers
(`ltr-storage::TxIndexDb`, `ltr-node::txindex`). A thread follows the active chain on its own, one block per
hold of the node lock, committing up to 100 blocks per write together with the new marker. If the marker's
block left the active chain (a reorganisation, possibly while the node ran without the index), it steps
back, removing that block's entries, until it rejoins the chain. Consensus never reads the index.

## The wallet service and the node
`ltr-walletd` follows the node's `/events` stream on a thread of its own and wakes its sync thread on each
event. Polling (`--poll-ms`, 30 s) is only the fallback for a lost stream.

## The explorer
`ltr-explorer` is also an RPC client only. A sync task polls the node's best block (`--poll-ms`);
when it differs from the explorer's tip, the task walks back to the common ancestor, undoes the
explorer's blocks above it (fetching each again from the node) and applies the node's blocks
forward, one redb write transaction per block. The same round refreshes an in-memory copy of the
mempool. Each change is published on a broadcast channel that `/api/events` streams to browsers
as server-sent events. The axum server answers the JSON API from the index (with small caches for
blocks and transactions that can no longer change) and serves the built web app from the same
origin. `apps/explorer-web` is a React app over that API; `apps/ui-kit` holds the components,
formatting and styles it shares with the web wallet. Details: `docs/EXPLORER.md`.

## The web wallet
`ltr-walletd` serves the web wallet itself, so keys never leave the process that holds them and no
other server sits between the browser and the wallet. One axum router carries the CLI's JSON-RPC API
(cookie auth at `POST /`), the browser API (`/api/session`, `/api/rpc`: session cookie, CSRF token,
same-origin check, method allowlist) and the app's files; a Host check in front of all of them
defeats DNS rebinding. `apps/wallet-web` is a React app over that API, sharing `apps/ui-kit` with
the explorer. It polls `getwalletinfo` and refreshes its views when the wallet's state changes.
Details: `docs/WALLET.md`.

## Operations
`latarisd --metricsport` serves Prometheus metrics from the node's own state (chain, mempool,
peers) on a separate listener, so scraping needs no RPC credentials and never contends with the API.
`devnet/up.sh` runs the whole system as native processes and `devnet/docker-compose.yml` runs it in
containers from the same host-built binaries. `devnet/devnet.py check` is the end-to-end acceptance
test across every program. Details: `docs/DEVNET.md`.

## Quality rules
- `#![forbid(unsafe_code)]` in every crate and binary, except `crates/ltr-windows`, a small Windows-only crate
  that calls the operating system (unsafe code allowed per module, the workspace's lints otherwise); the
  desktop app (`apps/desktop/src-tauri`, its own workspace) makes `libc` calls. Clippy pedantic with
  `-D warnings`.
- No `unwrap`/`expect`/`panic` outside tests; consensus amounts use checked arithmetic.
- Decoders check caps before allocating and reject trailing bytes and non-minimal encodings.
- Every consensus rule ID in SPEC.md has valid and invalid vectors in `testdata/consensus/`: `rules.json` holds
  blocks and addresses for every rule of §3–§6. It comes from `crates/ltr-chain/examples/rule_vectors.rs`, which
  checks each block against a real chainstate as it builds it. `crates/ltr-chain/tests/rule_vectors.rs` replays it
  and checks the coverage, and `scripts/vectors/rules_check.py` checks it independently from the spec.
- Every decoder of untrusted bytes is fuzzed with a property beyond "no crash" (canonical re-encoding,
  agreement of two ML-DSA implementations): `docs/FUZZING.md`.
- `scripts/check.sh` is the gate: fmt, clippy, all tests, web typecheck/unit/build/e2e, devnet script and
  compose checks, the fuzz seed regression, `cargo deny` and `cargo audit`.
- What is defended and what is not: `docs/THREAT_MODEL.md`; known open issues: `docs/KNOWN_ISSUES.md`; how
  the code is tested: `docs/TESTING.md`.

## Packaging notes
- `lataris-cli` is a second binary of the `latarisd` package, so integration tests get both freshly built
  binaries through `CARGO_BIN_EXE_*`.
- `tests/functional` is a harness library: spawn, RPC, stop, `kill -9`, restart, P2P ports and
  `addnode`, `sync_blocks`/`sync_mempools`, and a hand-driven `RawPeer`. The tests that use it live
  with the binaries they test, e.g. `bins/latarisd/tests/regtest.rs` and `bins/latarisd/tests/p2p.rs`
  (3-node sync and relay, partition and reorg, address discovery, invalid block ban, `kill -9`
  rejoin). `crates/ltr-p2p/tests/net.rs` drives the service in-process, with raw peers that break the
  protocol on purpose.
- `ltr-wallet-cli` is a second binary of the `ltr-walletd` package. Its functional test
  (`bins/ltr-walletd/tests/walletd.rs`) serves an in-process node through the real `ltr_rpc::router`,
  because another package's binary cannot be a dependency; the wallets run as real processes.
