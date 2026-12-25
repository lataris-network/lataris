# latarisd API

The wallet service has its own API on the node's RPC port plus two: see `docs/WALLET.md`. It includes
payment requests (SPEC [WAL-8]): `createinvoice` (`amount`, `label`?, `message`?, `expires_in`?) gives an
invoice on a fresh address with its `lataris:` URI; `getinvoice` (`id`) and `listinvoices` give each
invoice's status (`unpaid`, `pending`, `paid`, `underpaid`, `overpaid`, `expired`) with `late`,
`received`, `unconfirmed` and `confirmations`, recomputed from the wallet's own transactions. The web wallet may call all three. It also has coin control
(`listunspent` with labels, confirmations and a `frozen` flag; `freezecoins`, `unfreezecoins`; `inputs` and
`add_inputs` on `send`, `sendmany` and `createpslt`), a fee cap (default 100 units/vB and 0.01 LTR;
`max_fee_rate`, `max_fee`, `allow_high_fee`, which never lifts the limit of 1,000 units/vB on what the wallet
builds; error −50) on payments, fee bumps (`bumpfee`, `createbumppslt`)
and child payments (`cpfp`, `createcpfppslt`) and a dust warning (an output worth less than spending
it costs is refused unless `allow_uneconomic`; error −51), labels of addresses, transactions and outputs
(`setlabel` with `ref`, `exportlabels`, `importlabels`, in the BIP-329 wallet-label format, JSON Lines; labels of other people's
addresses, the address book, are held back unless `include_contacts`), the recovery card
(`getrecoverycard`, `testrestore`, SPEC [WAL-9]; `testrestore` is refused to a browser session), split recovery words (`splitrecoverywords`, `checkrecoverysheets`, SPEC [WAL-16]) and animated-QR frames of a PSLT (`encodepsltframes`,
`decodepsltframes`, SPEC [WAL-10]). With `--webhook-url` it also posts signed invoice events (HMAC-SHA256
over `timestamp.body`, at-least-once with retries from an outbox on disk) to a receiver; `getwebhookinfo`
and `getwebhooksecret` serve the command line only (`ltr-wallet-cli invoice webhooks|webhook-secret`), and
no method sets the URL. With `--pay-bind` it also serves a payment page for customers on a second listener of
its own (`--pay-public-url`, `--pay-key-file`, `--pay-shop-name`, `--pay-return-url`, `--pay-frame-ancestor`,
`--pay-max-open`, `--pay-invoices-per-minute`, `--pay-max-connections`, `--pay-max-request-bytes`,
`--pay-trusted-proxy`, each also
as an `LTR_WALLET_PAY_*` variable; off by default): it makes an invoice only for a link signed with the pay key,
shows one invoice to the holder of its page token, and answers no JSON-RPC method (docs/PAY.md);
`ltr-wallet-cli invoice pay-link` signs such a link with the pay key. Everyday payments: `sendall` and `createsendallpslt` (every spendable coin to one address,
the fee taken from the amount), `cancelpayment` and `createcancelpslt` (a pending payment replaced by one to the
wallet itself), `listrecipients` (the addresses already paid), and search parameters on `listtransactions`
(`query`, `direction`, `since`, `until`, `min_amount`, `max_amount`); a transaction's `label` is in
`listtransactions` and `gettransaction`. `docs/WALLET.md` has the parameters and results (webhooks: "Payment requests",
"Webhooks").

The node serves one HTTP endpoint on loopback (default RPC ports: main 47332, testnet (devnet) 47432,
regtest 47532; see `Network::default_rpc_port`). Every request needs HTTP Basic auth:

- **Cookie (default):** at start the node writes `__cookie__:<64 hex>` to
  `<datadir>/<network>/.cookie` with mode 0600 and deletes it on exit. Clients read it. Lataris programs
  connect to the node directly: a proxy that the environment names (`ALL_PROXY`) never gets the credentials.
- **Fixed credentials:** `--rpcuser` and `--rpcpassword` (or `LTR_RPCUSER` and `LTR_RPCPASSWORD`),
  instead of the cookie. An empty password is never accepted: nobody signs in with it. Prefer the
  environment variable or `lataris.toml` (mode 0600) to the command line, which every user of the
  machine can read in the process list.
- **Users for services:** `--rpcauth <name>:<role>:<salt-hex>$<hmac-sha256-hex>`, repeatable, or
  `rpcauth = ["…", "…"]` in `lataris.toml`. The salt is 16 random bytes; the HMAC is HMAC-SHA256
  keyed with the salt's bytes over the password's UTF-8 bytes, so the node's configuration holds no
  password. Each user has a role (below) and may call only that role's methods. A name is 1 to 64
  letters, digits, `-`, `_` or `.`, appears once, and is neither `__cookie__` nor the `--rpcuser`;
  a malformed entry stops the node at start. Passwords are checked through the HMAC, compared in
  constant time.

Every credential check compares two HMACs of a fixed length (the node keeps the cookie and the
`--rpcpassword` only as HMACs under a key drawn at start, and puts what a request presents through
the same HMAC), and a request naming an unknown user costs the same work as one naming a known user
with a wrong password: the time an answer takes shows neither how long a secret is, nor how much of
a guess was right, nor whether a user name exists. A `lataris.toml` that holds `rpcpassword` or
`rpcauth` should be readable by its owner only (`chmod 600`).

The cookie and `--rpcuser` may call every method (`admin`). `lataris-cli rpcauth <name> <role>`
makes a user without asking a node: it prints a random 32-byte password in hex on a line of its own,
after the line starting `# Password`, then the matching option on the line starting `--rpcauth=`
(single-quote it in a shell: it contains `$`). The password goes to the service
(`--node-rpcuser <name> --node-rpcpassword <password>` of the explorer, the pool, the miner and the
wallet service), the option to latarisd.

| Role | May call | For |
|---|---|---|
| `read` | every method that changes nothing (no node state, mempool, peers, bans or files) and shows nothing of the node's place in the network: the `get…` methods except `getblocktemplate` and the peer and address ones below, `decoderawtransaction`, `estimatesmartfee`, `validateaddress`, `verifymessage`, `verifytxoutproof`, `uptime`, `help`; REST and `/events`. Peers are seen as counts only (`getconnectioncount`, `gethealth`) | `ltr-explorer` |
| `mining` | `read`, `getblocktemplate`, `submitblock` | `ltr-miner`, `ltr-pool` |
| `wallet` | `read`, `sendrawtransaction` | `ltr-walletd` |
| `admin` | every method, also `stop`, `generatetoaddress`, `invalidateblock`, `reconsiderblock`, `savemempool`, `dumptxoutset`, `loadtxoutset`, `addnode`, `addpeeraddress`, `disconnectnode`, `setban`, `clearbanned`, `setnetworkactive`, and the methods that show peers' or the node's own network addresses: `getpeerinfo`, `getnodeaddresses`, `getaddednodeinfo`, `listbanned`, `getnetworkinfo` | the cookie, `--rpcuser` |

Every method has one row in `ltr_rpc::access::METHOD_ROLES`; a method without one is served to
nobody, and the tests fail until it is classified. A method outside the caller's role is answered
with error −32001 "method not allowed for this user" (nothing runs) and logged with the user's name
and the method. `help` lists only the methods the caller may call.

`gettxoutsetinfo` reads the whole UTXO set under the node lock. For the administrator it always
does; for every other role (the explorer's supply check) the totals are computed at most once a
minute and otherwise answered from the last computation, whose `height` and `bestblock` name the
block they are at (the same tip is never read twice). With no answer yet and none allowed at the
moment, the call fails with error −32003 (try again later).

### Limits per role
| | `admin` | `mining` | `read`, `wallet` |
|---|---|---|---|
| Request body | 64 MiB | 33,048,576 bytes (a maximum-weight block in hex, and 1 MiB) | 1 MiB (a standard transaction in hex fits) |
| Calls in one batch | 1,000 | 100 | 100 |
| Answer to one request (all of a batch) | 256 MiB | 64 MiB | 64 MiB |

The credentials are checked before any of the body is read, so a client without them never has a
body read. A body whose declared length is over the caller's limit is refused at once with `413`;
one sent in chunks is cut off with `413` as soon as it passes the limit. A longer batch is refused
whole (error −32600) before any call runs. Once an answer passes its size limit, the call that
passed it and every later call of the batch are answered with error −32002 instead, and the later
calls are not run: split the batch or ask for less.

A failed login is answered after a 250 ms delay with a plain `401`, without a `WWW-Authenticate`
challenge, so a browser never offers a password dialog for the port. A request without `Basic`
credentials (no `Authorization` header, or another scheme) gets the same `401` at once.

Failed logins are limited: 20 a minute from one source and 100 a minute from all sources together
(token buckets that refill over the minute; a login that succeeds costs nothing). Past either limit a
request gets `429` at once, with `Retry-After`, and its credentials are not looked at, so sending many
guesses at the same time reveals nothing more. A credential that has worked since the node started (the
whole `Authorization` value, remembered as an HMAC, the last 64) passes without counting, so the
explorer, the wallet service and the pool keep working while someone else guesses. A request without
`Basic` credentials never counts. Two right credentials are checked before the limit, so no number of
failed logins keeps out the services that hold them, even just after a restart: the node's own random
cookie, and an `--rpcauth` password of the form `lataris-cli rpcauth` and
`contrib/deploy/rpc-credentials.sh` generate (32 random bytes as 64 lowercase hex characters). A wrong
password of either form counts like any other, so the check before the limit gives a guesser nothing;
it costs about four HMACs per request and one constant-time comparison per `--rpcauth` user (the MACs of
the users' names are computed once, at start). Only the form is checked: an
`--rpcauth` password a person chose in that form would skip the limit too, so let the tools generate
them. `--rpcpassword`, and `--rpcauth` passwords of any other form, stay limited. The source is the
peer's address (an IPv6 /64 as one), which latarisd's HTTP server passes on with every request; the
loopback addresses (127.0.0.0/8 and `::1`) are one source, which takes nothing from the
bucket of all sources, so local failures never hold up remote clients, nor remote failures local
ones. Binding to a non-loopback
address needs `--allow-nonloopback-rpc`; the API is plain HTTP, so credentials cross the network
unencrypted unless a TLS proxy or a tunnel carries them. Browsers never call this API; the explorer
and wallet servers do.

## JSON-RPC 2.0: `POST /`
Request `{"jsonrpc":"2.0","id":…,"method":…,"params":[…]}`. Parameters are positional. Batches
(a JSON array of requests) are supported; each call in a batch is checked against the caller's role
on its own. Responses are HTTP 200 with either `result` or `error: {code, message}`, and an error that a
person can meet also has `error.data` (see *Error reasons*).

`POST /` also refuses, before running any method, what a web page in a browser could send: a body not
declared `Content-Type: application/json` (415; a page can send that type to another origin only
after a CORS preflight, which the node never answers), an `Origin` header that does not name the
node itself, and `Sec-Fetch-Site: cross-site` or `same-site` (403). `lataris-cli`, the SDKs and the
services send `application/json` and neither header.

Answers name a network by its identifier: `main`, `devnet` (the public test network, called
testnet in every user interface) or `regtest`. `--network testnet` and `--network devnet` select the
same network.

Amounts appear as an exact decimal string (`"value": "50.00000000"`) and an integer number of
base units (`"value_units": 5000000000`). Fee rates are in units per virtual byte.

An output's lock is shown as `{"version", "type", "program", "address"?}`. `type` is `data`, `p2pqh`, `p2pqms`,
`p2slh` or `p2hyb` (versions 3 and 4), `p2pt` (a policy tree, version 5, [PT-TREE]), `reserved` (anyone can
spend it, [LOCK-5]) or `malformed`. Versions 3, 4 and 5 are named by the rules of the next block, the first that
could spend the output: below the network's activation height, and where it has none, they are `reserved`. Today
versions 3 and 4 are active on regtest only, version 5 on every network from genesis. The explorer names the same
classes by the same rule.

| Method | Params | Result |
|---|---|---|
| `getblockchaininfo` | | chain, blocks, headers (best header height), bestblockhash, bits, target, nextbits, time, mediantime, chainwork, genesishash, pow (the proof-of-work engine of this process: `"RandomX-LTR"`, SPEC [POW-4]), pow_key (the RandomX key of the next block, SPEC [POW-2]), savings (whether savings outputs, versions 3 and 4, are active: see "Savings outputs" below), initialblockdownload (SPEC [OPS-1]: the tip is more than 24 hours older than the node's clock or has less work than the network's minimum; once false it stays false until restart; it turns false when a tip change or the start gives a recent tip with enough work, whether or not anyone asked then), pruned (SPEC [CHAIN-5]: true when the node prunes or has pruned, and while a UTXO snapshot's blocks below its base are not all validated), pruneheight (when pruned: every block from this height to the tip is stored), prune_target_size (bytes, when `--prune` is on), snapshot (SPEC [CHAIN-6], only while a loaded snapshot is being validated: `{status: "assumed-valid snapshot, background validation in progress", base_hash, base_height, validated_height, progress}`) |
| `getbestblockhash` / `getblockcount` | | tip hash / height |
| `getblockhash` | height | hash on the active chain |
| `getblockheader` | hash, verbose=true | header JSON (confirmations −1 off the active chain) or hex |
| `getblock` | hash, verbosity=1 | 0: hex · 1: JSON with txids · 2: JSON with transactions. A block a pruning node has deleted: error −1 "block not available (pruned data)" |
| `getrawtransaction` | txid, verbose=false, blockhash? | the mempool, then the given block or, without one, the block the transaction index (`--txindex`) names. Without the index, a confirmed transaction needs its block hash. A pruned block gives the same error as `getblock` |
| `getindexinfo` | | `{"txindex": {…}, "basic block filter index": {…}}`, each `{"synced", "best_block_height"}` and present only when the node keeps that index; `{}` with neither |
| `getblockfilter` | blockhash, filtertype="basic" | `{"filter", "header"}` (hex) of the block's compact filter (SPEC [P2P-20]); needs `--blockfilterindex` |
| `decoderawtransaction` | hex | transaction JSON |
| `sendrawtransaction` | hex | txid; resending a mempool transaction returns its txid |
| `gettxout` | txid, n, include_mempool=true | unspent output or `null` |
| `gettxoutproof` | [txids], blockhash? | hex proof that the transactions (at most 100) are in one block (SPEC [RPC-1]): the block header, its transaction count, and a partial merkle tree. Without a block hash the transaction index (`--txindex`) finds the block of the first txid. Errors: −8 for an empty list, more than 100 txids or a txid given twice, −5 when a txid is not in the block, the `getblock` pruned error for a block deleted by pruning |
| `verifytxoutproof` | proof (hex) | the txids the proof proves, in block order. Errors: −22 for a proof that does not decode or fails the tree checks (unused hashes or bits, equal siblings, which would repeat a subtree, a subtree marked as proving a txid that proves none), −8 when its root is not its header's or its transaction count is not the block's, −5 when its block is not in the active chain. Needs only the header, so a pruned node verifies proofs of blocks it no longer stores |
| `gettxoutsetinfo` | | height, bestblock, txouts, total_amount (+ `_units`), hash_serialized: SHA-256 over every coin (outpoint, then `height u32 ‖ is_coinbase u8 ‖ TxOut`) in outpoint-key order. Two nodes on the same tip have the same hash. Reads the whole set: slow on a large chain. Roles other than `admin` get it at most once a minute (see above) |
| `getmempoolinfo` | | size, bytes (vsize), total_fee_units, maxmempool, minrelayfeerate |
| `getrawmempool` | verbose=false | txids, or txid → entry |
| `getmempoolentry` | txid | fee, vsize, feerate, depends, spentby, descendantcount |
| `savemempool` | | writes `mempool.dat` |
| `estimatesmartfee` | conf_target (1–1008) | `{feerate, unit, blocks, source}`: `source` is `history` when the rate comes from which transactions confirmed how fast (SPEC [POL-12]), `mempool` while there is not enough history |
| `getblocktemplate` | `{longpollid}`? | version, height, previousblockhash, bits, target, curtime, mintime, coinbasevalue, fees, transactions (data, txid, wtxid, fee, weight), weightlimit, longpollid, seed_hash (the RandomX key of the block, SPEC [POW-2]), next_seed_hash (the next epoch's key once its block exists, else null). See *Long-poll* below |
| `submitblock` | hex | `null` (new tip) or `"inconclusive"`, `"duplicate"`, `"duplicate-invalid"`, `"prev-blk-not-found"`, `"bad-prevblk"`, `"rejected: <rule>"` |
| `generatetoaddress` | n, address, maxtries=1e6 | block hashes (regtest only) |
| `validateaddress` | address | `{isvalid, address, network, lock}` or `{isvalid:false, error}` |
| `invalidateblock` / `reconsiderblock` | hash | `null`. While a UTXO snapshot is being validated, a change at or below its base is refused (error −1) |
| `dumptxoutset` | path | `{coins_written, base_hash, base_height, path, txoutset_hash}`: the UTXO set at the tip in the snapshot format of SPEC [CHAIN-6]; `txoutset_hash` equals `gettxoutsetinfo`'s `hash_serialized`. The file is written only inside the node's data directory: `path` is a name relative to `<datadir>/<network>/` (subfolders allowed); an absolute path or a `..` component is refused (error −8). An existing file is never overwritten. Holds the node lock while it writes |
| `loadtxoutset` | path | `{coins_loaded, tip_hash, base_height, path, status}`: loads a snapshot as the active chainstate (SPEC [CHAIN-6]). Refused (error −1) unless the file's base, height, coin count and hash are in this release's table of trusted snapshots (empty on main, testnet and regtest today), the base header is known (sync headers first), the active chain is below the base, no snapshot is loaded or was rejected here before, and the node runs without `--txindex` and `--blockfilterindex`. Blocks below the base are then validated in the background; a mismatch stops the node with an error |
| `getchainstates` | | `{headers, chainstates}`: one entry `{blocks, bestblockhash, validated: true, status: "fully validated"}` (with `snapshot_blockhash` once a snapshot's validation completed), or, while a snapshot is being validated, the validated chainstate `{blocks, bestblockhash, validated: true, status, progress}` then the active snapshot chainstate `{blocks, bestblockhash, snapshot_blockhash, validated: false, status: "assumed-valid snapshot, background validation in progress"}` |
| `gethealth` | | one summary for operators (SPEC [OPS-1]): `{status, time, chain, peers, disk, mempool, clock, fatal_error, warnings}`. See *`gethealth`* below |
| `uptime` / `help` / `stop` | | |

#### `gethealth`
One call for a monitoring system or an operator (SPEC [OPS-1]). It never fails while the node answers RPC;
what is wrong is in `warnings`.

| Field | Meaning |
|---|---|
| `status` | `error` after a fatal failure (the node is stopping), `warning` when `warnings` is not empty, else `ok` |
| `time` | the node's clock, Unix seconds (shifted on a regtest node started with `--mocktime-offset`, [OPS-4]) |
| `chain` | `chain` (network), `blocks`, `headers`, `bestblockhash`, `tip_time`, `tip_age_secs` (node clock minus tip time), `initialblockdownload` (as in `getblockchaininfo`), `verificationprogress` (tip height divided by best header height, 4 decimals as a string: a count of blocks, not of transactions or time), `pruned`, `pruneheight` (null unless pruned), `snapshot` (null, or while a UTXO snapshot is validated in the background, [CHAIN-6]: `{status, base_height, validated_height, progress}`) |
| `peers` | null when the P2P service does not run; else `connections`, `connections_in`, `connections_out`, `handshaken`, `networks` (`{ipv4, ipv6, onion, i2p}` connection counts, [P2P-26]), `networkactive`, `known_addresses` and `tried_addresses` (how many addresses the node's address manager holds, which other nodes told it about, are not verified and may be out of date; and how many of those it has connected to itself, a lower bound on the nodes that can be reached and no census, [P2P-9]), `address_networks` (the same two counts for each of `ipv4`, `ipv6`, `onion` and `i2p`: `{ipv4: {known, tried}, …}`; the rows add up to the totals). Counts only: no address is shown, so the `read` role may see them |
| `disk` | `free_bytes` (what the node may still write on the fullest of the filesystems its files are on, `statvfs`: the data directory's, and that of each symbolic link inside it, such as `blocks/` moved to another disk; null where the system cannot say), `datadir_bytes` (the files under `<datadir>/<network>/`, those behind symbolic links included, summed on each call), `low_disk_bytes` (the `low_disk` threshold) |
| `mempool` | `size`, `bytes` (virtual size), `maxmempool`, `usage` (`bytes` over `maxmempool`, 4 decimals as a string) |
| `clock` | `offset_secs`: the median of the outbound peers' clock offsets (their `version` time minus this node's clock; the upper middle value for an even count); null with no outbound peer. Inbound peers are left out: whoever connects chooses them. `peers`: how many it is over |
| `fatal_error` | the failure that stopped the node (a storage error, a chain it cannot follow), or null |
| `warnings` | `[{code, message}]`, in this order of codes: `fatal_error`; `low_disk` (less than 1 GiB free); `network_inactive` (`setnetworkactive false`) or else `no_peers` (no connection finished its handshake); `stale_tip` (the tip is more than 30 target spacings old, 30 minutes on main's one-minute blocks; a node in its initial block download has it too); `clock_offset` (the median offset is more than 10 minutes either way) |

The codes are stable: an alert should match `code`, never `message`. The same facts are on the metrics page
(below).

#### `getblocktemplate` long-poll
`longpollid` is `<chain changes>:<mempool additions>`, two counters the node keeps from start-up. Calling
`getblocktemplate [{"longpollid": "<id from an earlier template>"}]` waits and then returns a fresh template:
- **at once** when the active chain has changed since that id (a new block, a reorg);
- after **5 s** of waiting when only the mempool has gained transactions, so a busy mempool does not make miners
  rebuild their work for every transaction;
- after **60 s** otherwise. The template may then be identical: poll again.
- **at once** when the node begins to shut down (`stop` or SIGTERM), so an open long-poll never holds up the
  exit.

At most 16 long-polls wait at once (each holds one of the node's worker threads). One more is held for 10 s
without a thread and then answered with the current template, as a long-poll that timed out would be: poll
again.

An id that is not two integers is error -8. `ltr-miner` keeps one long-poll open at all times; its HTTP timeout
(90 s) is longer than the node's 60 s.

### Savings outputs (ADR 0016, ADR 0020)
Output versions 3 (P2SLH) and 4 (hybrid) are savings outputs only from the network's activation height; below
it, and on a network without one, they are reserved and anyone can spend them ([LOCK-5]). `getblockchaininfo`
reports the state in `savings`:

| Field | |
|---|---|
| `activation_height` | the height compiled into this release, or `null`: none. Today `0` on regtest, `null` on main and the testnet |
| `active` | whether the next block is at or above it |
| `offered_from` | the height from which wallets hand out and pay savings outputs, or `null`: the activation height and a wait after it (SPEC [WAL-12]: 1,440 blocks on main, 2,880 on the testnet, none on regtest), so that no short reorganisation can take a new one back below the height |
| `address_versions` | the savings address versions to accept for the next block: `[3, 4]` from `offered_from`, else `[]` |

During the wait (`active` is true, `address_versions` still `[]`) two kinds of answer differ on purpose. What shows an
output that exists names it by the rules that protect it now: `decoderawtransaction` here, `listunspent` and
`decodepslt` of the wallet service, and the explorer give its savings address. What judges an address somebody is
about to pay refuses it until the wait is over: `validateaddress` of both services, payments and invoices, since a
short reorganisation could still take a new output back below the height. The address shown is the one that becomes
valid at `offered_from`.

A program that decodes addresses itself has no chain state: it passes `address_versions` as the active versions
of its decoder (`activeVersions` in the TypeScript SDK, `active_versions` in the Python and Rust ones), and reads
it again as the chain grows, since a reorganisation across the height can take it back to `[]`. It is the state of
this node: take it from your own.

### Network (SPEC §7)
Addresses are `ip:port`. A bare IP means the network's P2P port: main 47333, testnet (devnet) 47433,
regtest 47533.

Every method below but `getconnectioncount` needs the `admin` role: they change the network or show peers'
or the node's own addresses.

| Method | Params | Result |
|---|---|---|
| `getconnectioncount` | | number of peers |
| `getpeerinfo` | | per peer: id, addr (`name.onion:port` or `name.b32.i2p:port` for an overlay peer), network (`ipv4`, `ipv6`, `onion`, `i2p`; `onion` for every peer on the `--onionbind` listener, [P2P-27]), mapped_as (the peer's AS number under `--asmap`, or null, [P2P-28]), addrlisten, connection_type (inbound/outbound/manual), inbound, handshake, version, services, subver, startingheight, synced_headers, conntime, lastrecv_secs_ago, bytessent, bytesrecv, pingtime (s), misbehavior, inflight_blocks, relaytxes, transport_protocol_type (`v1` or `v2`; empty while negotiating), session_id (v2: 64 hex digits, the same at both ends of the connection unless someone is in the middle; `null` on v1), authenticated (a pinned peer proved its identity, [P2P-16]), timeoffset (the peer's clock minus this node's in seconds, from the time in its `version`; null before it arrives, [OPS-1]) |
| `getnetworkinfo` | | subversion, protocolversion, localaddress, connections, connections_in, connections_out, networkactive, totalbytessent, totalbytesrecv, p2p_fingerprint (this node's identity, for others to pin, [P2P-16]), proxy (the SOCKS5 proxy outbound connections go through, or null, [P2P-21]), onlynet (the networks dialled, `[]` for all, [P2P-26]), onionaddress (the `--onionbind` listener, or null, [P2P-27]), asmap (the loaded AS map's SHA-256, its `sha256` line, or null, [P2P-28]), known_addresses and tried_addresses (the addresses in the address manager, which other nodes told it about, unverified and some perhaps out of date; and those of them the node has connected to itself, a lower bound on the nodes that can be reached and no census, [P2P-9]), address_networks (the same counts for each of `ipv4`, `ipv6`, `onion` and `i2p`, as `{known, tried}`; counts only, never the addresses) |
| `setnetworkactive` | state | the new state; `false` drops every peer and refuses new ones |
| `addnode` | addr (`ip:port`, or an onion or I2P `name[:port]`, [P2P-22]), `add`\|`remove`\|`onetry` | `null`; `add` keeps reconnecting (every 2 s). An address on a network `--onlynet` leaves out: error −8 ([P2P-26]) |
| `getaddednodeinfo` | | `[{addednode, connected}]`; a pinned address is `connected` only once the node's own connection to it has proved the pinned identity ([P2P-16]) |
| `disconnectnode` | addr, or `""` and node id | `null` |
| `setban` | ip, `add`\|`remove`, bantime=86400 s, absolute=false | `null` |
| `listbanned` | | `[{address, banned_until}]` (bans and misbehaviour discouragements) |
| `clearbanned` | | `null` |
| `getnodeaddresses` | count=1 | `[{time, services, address, port}]` from the address manager |
| `addpeeraddress` | ip, port | `{success}` |

Error codes (−32700 to −32603 are the JSON-RPC 2.0 codes):

| Code | Meaning |
|---|---|
| −32700 | parse error |
| −32600 | invalid request |
| −32601 | unknown method |
| −32602 | bad params |
| −32603 | internal error |
| −32001 | method not allowed for this user (an `--rpcauth` user's role does not include it) |
| −32002 | the answer would pass the size limit of the caller's role (see *Limits per role*) |
| −32003 | busy: computed at most once per interval for this user (`gettxoutsetinfo`); try again later |
| −1 | misc |
| −5 | not found / bad address |
| −8 | bad parameter value |
| −9 | P2P disabled |
| −22 | decode failure |
| −23 | node already added |
| −24 | node not added |
| −25 | missing inputs |
| −26 | rejected (the message names the SPEC rule, e.g. `[POL-6] …`) |
| −27 | already in the chain |
| −29 | node not connected |
| −30 | invalid IP |

### Error reasons
An error that a person can meet carries `error.data`, an object with a stable `reason` (lower-case words with
underscores) and, for some, the figures a sentence needs. It is additive: the `code` and the English `message` are as
before, an error without a reason has no `data`, and a client that ignores `data` loses nothing. A client that words
errors in the user's language (the web wallet, `apps/wallet-web/src/errorreason.ts`) maps each reason to a sentence of
its own and shows the English `message` only for a reason it does not know. A reason is never renamed or reused; a new one
is added with its sentence in all thirteen catalogues.

| Reason | Where | `data` besides `reason` |
|---|---|---|
| `wallet_locked`, `wallet_db_locked` | -13 | |
| `unlocked_elsewhere` | -13 (a browser asked to sign with an unlock made from the command line or by another browser session) | |
| `wrong_password` | -14 | |
| `too_many_attempts` | -52 | `wait_secs` |
| `no_wallet` | -18 | |
| `insufficient_funds` | -6 | `needed_units`, `available_units` |
| `fee_too_high` | -50, -8 | `max` (units/vB, when the limit is a rate) |
| `fee_too_low`, `fee_rate_out_of_range` | -8 | `max` (`fee_rate_out_of_range`) |
| `not_enough_for_fee` | -8 | `fee`, `dust` (units) |
| `uneconomic_output` | -51 | `spend_cost_units`, `fee_rate` |
| `invalid_address` | -5 | |
| `address_wrong_network` | -5 | `expected`, `found` (network names) |
| `amount_below_dust` | -8 | `dust` (units) |
| `invoice_amount_out_of_range` | -8 | `dust` (units) |
| `amount_invalid`, `no_recipients`, `invalid_pslt`, `invalid_words` | -8 | |
| `wallet_not_synced`, `node_unreachable`, `storage_error` | -8, -1 | `wallet_not_synced` also while a restored, new watch-only or multisig wallet, or a rescan, has not finished its scan: no address and no invoice until then |
| `blocks_missing` | -8: the wallet would have to read the chain again from a block the node no longer has (a pruned node); nothing was changed | `height` |
| `tx_rejected`, `tx_already_confirmed` | the node's -25, -26, -27 | |
| `rate_limited` | -32003 | |
| `method_not_allowed`, `answer_too_large` | -32001, -32002 | |
| `not_available_here` | -32601 (a method the web or browser wallet does not offer) | `method` |
| `swaps_elsewhere` | -32601 (swap methods in a host without swaps) | |
| `watch_only`, `wallet_exists`, `key_pool_empty`, `wallet_wrong_network`, `bad_wallet_file`, `weak_wallet_file`, `wallet_inconsistent`, `unknown_coin` | -4 | |
| `wallet_unfinished` | -4, any call that makes a wallet: the wallet directory holds a `wallet.ltw` without its database, and it is not the file of the words and password given; nothing was changed ([WALLET.md](WALLET.md), "A creation cut short") | |
| `watch_export_invalid`, `watch_export_wrong_network` | -4: `decodewatchframes`, and `createwatchonly` or `importwatchkeys` given the `LTRW/` frames of a watch-only export ([SIGNER.md](SIGNER.md) section 11) | |
| `multisig_cosigner_count`, `multisig_threshold`, `multisig_keys_missing`, `multisig_bundle_count`, `multisig_key_invalid`, `multisig_key_twice`, `multisig_key_differs`, `multisig_key_gap`, `multisig_key_repeated`, `multisig_not_a_cosigner`, `multisig_own_key_differs` | -8, `createmultisig` and `importmultisigkeys` (docs/WALLET.md, "Shared wallets") | `cosigner` (its place in the setup, from 0) where one cosigner's keys are at fault; `max` (`multisig_cosigner_count`); `cosigners` (`multisig_threshold`, `multisig_bundle_count`); `given` (`multisig_bundle_count`); `from` (`multisig_key_gap`) |
| `setup_id_mismatch`, `setup_id_length`, `cosigner_keys_needed`, `setup_id_needed` | -8, `createmultisig`, `importmultisigkeys` and `discardmultisigwallet` (a `setup_id` that is not the setup's; one that has not 40 digits; a browser asking for a coordinator; a browser writing a setup without the `setup_id` the cosigners compared) | `setup_id`, `expected` (`setup_id_mismatch`); `digits`, `needed` (`setup_id_length`) |
| `multisig_keys_exist`, `no_multisig_keys`, `not_multisig` | -4: this device's cosigner keys already wait for their wallet (`createmultisigkeys`, and any call that would make another wallet); none wait (`discardmultisigkeys`, and `createmultisig` with `own_keys` when they were set aside meanwhile); not a shared wallet (`importmultisigkeys`, `exportmultisigsetup`, `recordsetupsaved`, `discardmultisigwallet`) | |
| `wallet_has_history` | -4, `discardmultisigwallet`: a payment has reached the shared wallet | |
| `invoice_shared_wallet`, `shared_keys_used_up` | -4, a shared wallet: `createinvoice` (each cosigner's device counts the addresses on its own, so one address could belong to two invoices); every address is used until every cosigner's next keys are added (`importmultisigkeys`) | |
| `share_unknown_word` | -8: a sheet of split recovery words ([WALLET.md](WALLET.md), "Split recovery words") | `share` (the sheet's number in the order given), `position` (the word's) |
| `share_length` | -8 | `share`, `words` |
| `share_checksum`, `share_invalid` | -8 | `share` |
| `shares_mixed_sets` | -8 | `share` (the first sheet not of the set of the sheets before it) |
| `share_duplicate` | -8 | `share`, `first` (the earlier sheet it repeats) |
| `shares_too_few`, `shares_too_many`, `shares_groups` | -8 | `needed`, `got` |
| `shares_digest` | -8 | |
| `shares_not_wallet` | -8 | `bytes` |
| `shares_iteration_exponent` | -8: a set made by another SLIP-39 tool with an iteration exponent above the limit the service reads | `exponent`, `max` |
| `split_parameters` | -8 | `threshold`, `count`, `max` |
| `no_recovery_words` | -8: `splitrecoverywords`, `checkrecoverysheets` in a shared (multisig) or watch-only wallet | |
| `vaults_unavailable`, `vaults_not_multisig`, `vault_*` | -8, the vault methods (docs/WALLET.md, "Vaults") | `max` (`vault_delay_out_of_range`), `max` (`vault_height_too_far`), `tip` (`vault_height_passed`), `height` (`vault_locked`, `vault_not_claimable_yet`, `vault_coins_immature`), `min_units` (`vault_amount_too_small`), `fee_units` (`vault_fee_rose`), `total_units` (`vault_spend_changed`), `fee_units` and `total_units` (`vault_claim_too_dear`), `height` and `blocks` (`vault_sheet_reads_far`) |
| `vault_funding_unknown` | -1: `createvault`, when the node's answer to the funding did not arrive (it may have been sent; the vault is kept) | `vault`, `txid` |
| `swap_*` | the swap methods | `getswapquotes` rows in `errors` also carry `reason` (and `min_units`, `max_units` for `swap_amount_range`) |

The vault reasons are `vault_unknown`, `vault_height_out_of_range`, `vault_delay_out_of_range`, `vault_height_passed`,
`vault_recovery_key_missing`, `vault_recovery_key_invalid`, `vault_recovery_key_network`, `vault_not_owner`,
`vault_renew_locked`, `vault_not_recovery`, `vault_sheet_needed`, `vault_locked`, `vault_not_claimable_yet`,
`vault_unconfirmed`, `vault_empty`, `vault_sheet_invalid`, `vault_sheet_network`, `vault_sheet_not_ours`,
`vault_sheet_unavailable`, `vault_amount_too_small`, `vault_height_too_far`, `vault_recovery_key_own`,
`vault_coins_immature`, `vault_fee_rose`, `vault_spend_changed`, `vault_claim_too_dear`, `vault_sheet_reads_far` and
`vault_funding_unknown`.
The swap reasons are `swap_quote_expired`, `swap_not_signed`, `swap_quote_other_network`, `swap_terms_differ`,
`swap_exists`, `swap_maker_paused`, `swap_pair_not_traded`, `swap_amount_range`, `swap_quote_mismatch`,
`swap_fees_exceed`, `swap_chain_stale`, `swap_maker_unknown`, `swap_maker_identity`, `swap_maker_url_invalid`,
`swap_bitcoin_address_invalid`, `swap_no_bitcoin_address_needed`, `swap_ethereum_address_invalid`, `swap_cannot_cancel`, `swap_nothing_to_refund`,
`swap_refund_not_open`, `swap_abort_unavailable`, `swap_node_refused`, `swap_network_not_allowed`, `swap_internal`,
`swap_source_unreachable`, `swap_sources_disagree`, `swap_storage`, `swap_changed`, `swap_request_failed`,
`swap_not_set_up`, `swap_not_found` and, for a refusal the engine words in none of these ways, `swap_refused`. The
reasons of a swap method that cannot run at all (`getswapinfo`'s `unavailable`) are the existing
`main_network`, `no_fee_estimates`, `no_bitcoin_sources`, `no_wallet`, `watch_only` and `not_active`; each Ethereum
pair of `getswapinfo` has its own: `no_ethereum_sources`, `no_ethereum_deployment` and `ethereum_unreachable`.
The web wallet's test (`errorreason.test.ts`) reads the Rust sources and fails when a reason is raised that the wallet
has no sentence for, or has a sentence for a reason nothing raises.

## REST (read-only, same auth, every role)
`GET /rest/chaininfo`, `/rest/block/{hash}` (verbosity 2), `/rest/headers/{hash}`,
`/rest/blockhash/{height}`, `/rest/mempool/info`, `/rest/mempool/contents`.
Errors: 404 not found, 400 bad parameter, 500 otherwise.

## Events: `GET /events` (server-sent events, every role)
`block {hash,height}` when a block joins the active chain, `disconnect {hash,height}` when one
leaves it, `tx {txid, wtxid}` when a transaction enters the mempool (also when it returns after a
reorganisation), and `lagged {missed}` if the client
fell behind (re-read state).

## Metrics: `GET /metrics` on `--metricsport` (Prometheus)
A separate listener, off unless `--metricsport <port>` is given. It binds to the `--rpcbind` address and
needs no authentication: it is read-only. The metric names are listed in `docs/DEVNET.md`, "Metrics". The
`gethealth` facts are there too: `ltr_chain_initial_block_download` (0/1), `ltr_chain_verification_progress`,
`ltr_disk_free_bytes` (absent where the system cannot say), `ltr_datadir_bytes`, `ltr_clock_offset_seconds`
(absent with no outbound peer) and `ltr_health_warning{code="…"}`, 0 or 1 for every code of `gethealth`'s
warnings, so an alert names the condition (`ltr_health_warning{code="low_disk"} == 1`).
