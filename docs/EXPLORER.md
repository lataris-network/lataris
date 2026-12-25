# The explorer

`ltr-explorer` is a block explorer for one node. It follows the node over JSON-RPC (cookie or
user/password auth), keeps its own index, and serves one origin: the web app (`apps/explorer-web`)
and the JSON API it uses. The browser never talks to the node, and the node needs no index of its
own.

```
browser ── http://127.0.0.1:<port>/        explorer-web (static files)
        └─ http://127.0.0.1:<port>/api/…   JSON + server-sent events
                       │
                  ltr-explorer ── explorer.redb (index)
                       │ JSON-RPC (cookie)
                  latarisd
```

## Running
```sh
ltr-explorer --network testnet --datadir ~/.lataris --web-dir apps/explorer-web/dist
```
| Flag | Default | |
|---|---|---|
| `--network` | `main` | main, testnet or regtest (`devnet` is accepted as the same network: the public test network's identifier, which data folders and the API keep) |
| `--datadir` | `~/.lataris` | the index goes in `<datadir>/<network>/explorer/`; the node's cookie is read from `<datadir>/<network>/.cookie` |
| `--bind` / `--port` | `127.0.0.1` / node RPC port + 3 | main 47335, testnet 47435, regtest 47535 |
| `--node-url`, `--node-cookie`, `--node-rpcuser`, `--node-rpcpassword` | | as for `ltr-walletd` |
| `--web-dir` | none | built web app; without it only the API is served |
| `--poll-ms` | 500 | how often the node's tip and mempool are checked |
| `--operator` | none | who runs it (a name, a contact), given in `/api/summary` (the web pages do not show it); also `LTR_EXPLORER_OPERATOR` |
| `--rate-limit` / `--rate-burst` | 20 / 100 | `/api/` requests a second per visiting address, and how many at once; `--rate-limit 0` turns the limit off |
| `--max-connections` / `--max-connections-per-address` | 512 / 32 | open connections in all, and from one address (IPv6: one /64; a /48 may hold four times as many); `--max-connections-per-address 0` turns the per-address cap off |
| `--max-requests-per-visitor` / `--max-streams-per-visitor` | 16 / 4 | `/api/` requests one visitor may have being answered at once, and live streams (`/api/events`) it may hold open; more are answered `429`. A visitor is counted like the rate limit (IPv6 per /64, the forwarded address from a `--trusted-proxy`); 0 turns a cap off. Also `LTR_EXPLORER_MAX_REQUESTS_PER_VISITOR`, `LTR_EXPLORER_MAX_STREAMS_PER_VISITOR` |
| `--max-streams-per-48` | 16 | live streams one IPv6 /48 may hold open, all its /64s together; more are answered `429`; 0 turns it off; also `LTR_EXPLORER_MAX_STREAMS_PER_48` |
| `--max-streams` | 256 | live streams open from every visitor together; more are answered `503` with `Retry-After: 30`. It must be at least 1 and below `--max-connections`, or the explorer does not start; also `LTR_EXPLORER_MAX_STREAMS` |
| `--max-stream-secs` | 1800 | a live stream is ended after this many seconds, and the page opens a new one; 0 never ends it |
| `--max-queries` | 32 | API queries answered at once; a request waits up to 5 seconds for its turn, then is answered `503` with `Retry-After: 2`. `/api/health` never waits; also `LTR_EXPLORER_MAX_QUERIES` |
| `--real-ip-header` | none | behind a reverse proxy, the header it sets to the visitor's address (`X-Forwarded-For`: its last entry is used), taken only from a `--trusted-proxy`; the rate limit and the per-visitor caps then count each visitor. The per-address connection cap still counts the connecting socket. Also `LTR_EXPLORER_REAL_IP_HEADER` |
| `--trusted-proxy` | `127.0.0.1`, `::1` | a reverse proxy's address allowed to set `--real-ip-header`; repeat for several, or separate with commas in `LTR_EXPLORER_TRUSTED_PROXIES` |
| `--max-reorg` | 100 | blocks undone at most when the node changes chains |
| `--cors-origin` | none | a site whose pages may read `/api/stats` from a browser, as its origin (`https://host[:port]`, no path); repeat or separate with commas for several; also `LTR_EXPLORER_CORS_ORIGIN`. See "Live stats" |
| `--wallet-api` | off | serve the wallet service for web wallets, `/api/wallet/v1/…` (see "The wallet service"); also `LTR_EXPLORER_WALLET_API` |
| `--wallet-node-cookie` | none | a file `user:password` of a node credential with the role `wallet`, which the wallet service broadcasts with (the explorer's own has the role `read`, which cannot send); without it broadcasting is answered `503`. Needs `--wallet-api`; also `LTR_EXPLORER_WALLET_NODE_COOKIE` |
| `--wallet-key-budget` | 20000 | address keys one visitor may ask the wallet service about per 10 minutes (a restore's 5,000-address window on both chains is about 10,000); also `LTR_EXPLORER_WALLET_KEY_BUDGET` |
| `--region-db` | none | the DB-IP Lite country file (`.mmdb`) behind `/api/region`; without it the answer is always `null`; a file that is not there yet is waited for (looked for every minute); also `LTR_EXPLORER_REGION_DB`. See "The region hint" |
| `--node-utxo-check-secs` | 600 | for the supply check, ask the node for its UTXO set totals (`gettxoutsetinfo`) at most this often, and only when the tip moved; 0 never asks |
| `--no-node-counts` | off | do not ask the node for the counts of the addresses it knows and do not publish them: `/api/network` then says `nodes` is `{available: false, reason: "hidden"}` (see "Insights", the network page); also `LTR_EXPLORER_NO_NODE_COUNTS` |

The API is read-only and unauthenticated, like any public explorer. It binds to loopback by default;
`--bind` to another address needs `--allow-public`.

## What an explorer can and cannot tell you (review finding R-16)
An explorer shows **one node's view** of the chain: the node it follows. `/api/summary` says so in
`trust.notice`, with the operator's name in `trust.operator` when `--operator` is given. The web pages show
neither.

- **Checked by the explorer itself, before a block is indexed:** the block is the one asked for (block 0
  must be this network's genesis block, transactions included); its header meets its own target, and
  that target is the one the chain requires at that height ([DIFF-1], [BLK-6], computed from the
  explorer's own copy of the earlier headers); its time is after the median time past of its parent
  ([BLK-7]) and at most two hours ahead of the explorer's clock ([BLK-8]); its transactions are the
  ones the header commits to (both merkle roots), within the weight and structure rules
  ([BLK-1]–[BLK-5]). A block that spends an output the index does not hold, or holds as spent, or
  pays out more than it spends, cannot be indexed and is refused too, and so is a block whose coinbase
  pays more than the subsidy plus the block's fees ([BLK-11]: the index knows both).
- **Reorganisations:** when the node's chain leaves the indexed one, the explorer undoes at most
  `--max-reorg` blocks (100 by default). A node that leaves it further down is refused, and nothing
  is undone. Without this bound a node could undo the whole index and serve a chain mined from block 1,
  where the required difficulty can be the lowest the network allows.
- **When it refuses**, by a node's bug or on purpose: indexing stops at the last good block,
  `/api/summary` and `/api/health` give the reason (`trust.rejected`, `rejected`), `/api/health`
  answers `"ok": false`, and every page shows the reason once it next loads the summary (at least once
  a minute). The mempool view keeps following the node. The refusal clears when the node serves a block
  that passes, or returns to the explorer's tip. If a deep reorganisation is real, restart with a larger
  `--max-reorg`, or delete `explorer.redb` to rebuild the index.
  A node upgraded after the height of a new rule can leave more than 100 blocks at its first start (SPEC
  [CHAIN-8]): rebuild the index after such a late upgrade.
- **Taken from the node on trust:** signatures, coinbase maturity and lock times, and which chain has
  the most work. A node that lies about these (or is on a minority chain) is shown as it is. An explorer
  that starts with an empty index takes the node's whole chain as it comes, as long as each block passes
  the checks above.
- **What it learns about you:** the operator sees every address, transaction and block you look up, and
  from where. Looking up your own addresses on someone else's explorer tells them which coins are yours.

**To be sure, run your own.** On the machine that runs your node:
```sh
latarisd --network main &                 # wait until it has caught up
ltr-explorer --network main --web-dir apps/explorer-web/dist
# then open http://127.0.0.1:47335/
```
It stays on loopback, reads the node's cookie, and needs about as much disk as the index of the chain
(see "The index").

**Serving it to others:** see "Self-hosting a public explorer" below: TLS in a reverse proxy, give
`--operator`, and keep a rate limit. The limit counts per visiting address (IPv6 per /64, as one host
often holds a whole /64, and each /48 together, with four times the limit, as one site often holds a
whole /48): the connecting socket's, or, with `--real-ip-header`, the address a trusted
reverse proxy forwards. Behind a reverse proxy, give `--real-ip-header X-Forwarded-For` (and, if the
proxy does not reach the explorer from loopback, `--trusted-proxy <its address>`): without it every
visitor shares the proxy's address, and so one limit. The header is read only on connections from a
`--trusted-proxy` (loopback by default), and only its last entry, the one the proxy added; from
anywhere else it is ignored, as anyone can write one. The limit covers `/api/`; the web app's files are
not limited. Over the limit, the API answers `429` with `Retry-After: 1`. When more than 50,000
addresses and /48s have been seen, the one seen least recently is forgotten first, so a flood of new
addresses never gives a visitor that keeps sending requests a fresh limit.

The rate limit counts requests as they start, not how many are still running. Each visitor, counted the
same way (IPv6 per /64, the forwarded address behind a trusted proxy), may also have at most
`--max-requests-per-visitor` requests being answered at once (16) and `--max-streams-per-visitor` live
streams (`/api/events`) open (4); a stream holds its place until it is closed, at most
`--max-stream-secs` (30 minutes), after which the page opens a new one. Past either cap the API answers
`429`, with `Retry-After: 1` for a request and `Retry-After: 5` for a stream. A household or office
behind one address shares these caps: four open explorer tabs there use up the streams. An IPv6 /48 may
hold `--max-streams-per-48` streams (16) across all its /64s, and all visitors together
`--max-streams` (256, half the connection cap), so streams never hold every connection; past that
total the answer is `503` with `Retry-After: 30`. Queries run on threads of their own and read the
index or ask the node: at most `--max-queries` (32) are answered at once, a request waits up to 5
seconds for its turn, then gets `503` with `Retry-After: 2`; `/api/health` never waits.

Reads of whole blocks and transactions from the node share one memory limit, 128 MB for every request
together. Before a read asks the node it reserves what it will take, from the size the index already
knows: six times the block's or the transaction's size (for a transaction also its block's size, which
the node reads to find it). A transaction's answer reserves sixteen times its size while it is built.
A read that finds no room within 2 seconds is answered `503` with `Retry-After: 2`. Only one read of a
given block or transaction runs at a time: other requests for it wait for that read and share its
result, and a failed read is answered to all of them and not kept, so the next request reads again.

Connections are capped too, since one request can hold a socket for a long time (an events stream, or
headers sent slowly). One address may hold `--max-connections-per-address` open connections (32), an
IPv6 /48 four times as many; further ones are closed at once. Past `--max-connections` in all (512), new
connections wait until one closes. A connection that reads and writes nothing for 60 seconds is closed;
an events stream writes a keep-alive every 15 seconds. A request's headers must arrive within 10 seconds
of the connection opening (the first request) or of the request's first byte (later requests on a
kept-alive connection), and its body within 10 seconds of its headers; a client that sends either
slowly, a byte at a time, is cut off then. Visitors from many addresses can still use up
the total, and then new visitors wait. The per-address cap counts the connecting socket, never `--real-ip-header`: a connection
is counted when it is accepted, before it sends any header. Behind a reverse proxy every connection
comes from the proxy, so set `--max-connections-per-address 0` there; the per-visitor caps above still
count each forwarded visitor.

## Self-hosting a public explorer
What follows puts `ltr-explorer` on the internet for other people: a node and the explorer on one server,
on loopback, with a reverse proxy in front that holds the TLS certificate. The main network
is live, and the public explorer at explorer.lataris.com shows it; an explorer of the testnet or regtest
shows coins that have no value. Its
pages name the network beside the wordmark and say nothing more about it (see "The web app").

**1. Build.** On the server, or on a machine of the same architecture:
```sh
cargo build --release --locked -p latarisd -p ltr-explorer   # -p latarisd also builds lataris-cli
pnpm install --frozen-lockfile
pnpm --filter @ltr/explorer-web build          # writes apps/explorer-web/dist
sudo install -m 0755 target/release/{latarisd,lataris-cli,ltr-explorer} /usr/local/bin/
sudo install -d /usr/local/share/lataris
sudo cp -r apps/explorer-web/dist /usr/local/share/lataris/explorer-web
```
`docs/RELEASE.md` describes reproducible builds; the explorer needs nothing beyond the files above.

**2. Run it under systemd.** `contrib/deploy/systemd/lataris-explorer.service` is a hardened unit
(`ProtectSystem=strict`, no capabilities, a system-call filter, `MemoryDenyWriteExecute`, `UMask=0077`)
that runs the explorer after `lataris-node.service`, on loopback, for testnet. It parses requests from
anyone, so it runs as a user of its own, `lataris-explorer`, with its index in `/var/lib/lataris-explorer`
(`--datadir`); the node's data directory and the other services' state are out of its sight
(`InaccessiblePaths=`). It reaches the node's RPC over loopback as the RPC user `explorer`, whose role
(`read`) allows no method that changes or stops the node. That user's credential, `explorer:<password>`,
is in `/etc/lataris/rpc/explorer` (root only, mode 0600), and systemd hands a copy to this unit alone
(`LoadCredential=node-rpc:/etc/lataris/rpc/explorer`, read with `--node-cookie=%d/node-rpc`).
`docs/TESTNET.md` ("Deploying with systemd") installs both units and the system users, and
`contrib/deploy/rpc-credentials.sh` makes the credential and writes its salted hash into the node's
settings. For another network change `--network` in both units. Optional settings go in
`/etc/lataris/explorer.env`, for example (behind the proxy of step 3, which sets
`X-Forwarded-For`, so the rate limit counts each visitor):
```sh
LTR_EXPLORER_OPERATOR="Example Org <explorer@example.org>"
LTR_EXPLORER_REAL_IP_HEADER=X-Forwarded-For
```
A flag without an environment variable goes in a drop-in rather than in the unit:
`sudo systemctl edit lataris-explorer`, then, for example to turn the explorer's own limit off when the
proxy limits instead (nginx below),
```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/ltr-explorer --network=devnet --datadir=/var/lib/lataris-explorer --node-cookie=%d/node-rpc --web-dir=/usr/local/share/lataris/explorer-web --max-connections-per-address=0 --rate-limit=0
```
and `sudo systemctl restart lataris-explorer`. The public testnet's explorer (contrib/deploy/README.md) keeps the
explorer's limit and sets these variables from `contrib/deploy/templates/lataris/explorer.env`.

**3. Put a reverse proxy with TLS in front.** `ltr-explorer` speaks plain HTTP only. Keep it on loopback
and let the proxy hold the certificate. Three things matter for the proxy: `/api/events` is a server-sent
events stream that must not be buffered (the explorer writes a keep-alive every 15 s), the explorer's
own security headers (`Content-Security-Policy` and the rest, see "Insights") must pass through unchanged,
and the visitor's address must reach the explorer in `X-Forwarded-For`, so that its rate limit counts
each visitor rather than the proxy.

Caddy (it gets and renews the certificate itself, and writes no access log unless told to). The deploy
kit's full file is `contrib/deploy/templates/caddy/sites/explorer.caddy`; the part that matters here:
```caddyfile
explorer.example.org {
	encode @notsse zstd gzip
	@notsse not path /api/events
	reverse_proxy 127.0.0.1:47435 {
		flush_interval -1
	}
	header Strict-Transport-Security "max-age=31536000"
}
```
The events stream is neither compressed (`@notsse`) nor held back (`flush_interval -1`). Caddy's
standard build has no request rate limit, so the explorer's own limit does that work: run the explorer
with `--real-ip-header=X-Forwarded-For --max-connections-per-address=0` (the unit already gives the
second; for the first, put `LTR_EXPLORER_REAL_IP_HEADER=X-Forwarded-For` in `/etc/lataris/explorer.env`).
Caddy replaces an `X-Forwarded-For` header sent by a client it does not trust (every client, unless its
`trusted_proxies` option names some) with the client's address, so the last entry is the visitor's, and
`--rate-limit` (20 a second, a burst of 100) counts each visitor, IPv6 per /64. Caddy on the same
machine reaches the explorer from loopback, which the explorer trusts by default; a proxy on another
machine needs `--trusted-proxy <its address>` too.

nginx (certificate from certbot or another ACME client), with per-visitor limits in the proxy:
```nginx
limit_req_zone  $binary_remote_addr zone=ltr_api:10m rate=20r/s;
limit_conn_zone $binary_remote_addr zone=ltr_conn:10m;

server {
    listen 443 ssl;
    listen [::]:443 ssl;
    http2 on;
    server_name explorer.example.org;
    ssl_certificate     /etc/letsencrypt/live/explorer.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/explorer.example.org/privkey.pem;
    add_header Strict-Transport-Security "max-age=31536000" always;
    access_log off;                       # see "What visitors should know"
    limit_conn ltr_conn 32;

    location / {
        proxy_pass http://127.0.0.1:47435;
    }
    location /api/ {
        limit_req zone=ltr_api burst=100 nodelay;
        limit_req_status 429;
        proxy_pass http://127.0.0.1:47435;
    }
    location = /api/events {
        proxy_pass http://127.0.0.1:47435;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 1h;
    }
}
server {
    listen 80;
    listen [::]:80;
    server_name explorer.example.org;
    return 301 https://$host$request_uri;
}
```
With these limits in nginx, the explorer's own can be turned off with `--rate-limit=0` (the drop-in
above). To keep it as well, counting each visitor, leave `--rate-limit` on and have nginx send the
visitor's address, which it does not unless told to: add `proxy_set_header X-Forwarded-For $remote_addr;`
to each `location` (nginx does not carry a `proxy_set_header` from `server` into a location that sets one
of its own, as `/api/events` does), and run the explorer with `--real-ip-header=X-Forwarded-For`.
`$remote_addr` replaces whatever the visitor sent. Behind either proxy, keep `--max-connections-per-address=0`: the per-address cap counts the
connecting socket, which is always the proxy, never the header. A visitor cannot dodge the rate limit by
writing an `X-Forwarded-For` of their own: only the last entry counts, the one the proxy adds, and only on
connections from a `--trusted-proxy` (loopback by default; a proxy on another machine needs
`--trusted-proxy <its address>`). The total `--max-connections` (512) and the per-visitor caps
(`--max-requests-per-visitor`, `--max-streams-per-visitor`) still apply. These examples were
written from the explorer's behaviour and each server's documentation; they have not been run against a
deployed explorer. The header handling is tested in-process: `a_forwarded_address_counts_only_from_a_trusted_proxy`
(the address chosen, IPv6 per /64), `behind_a_trusted_proxy_the_rate_limit_counts_each_forwarded_visitor`
(a served explorer, with and without `--real-ip-header`) and
`behind_a_trusted_proxy_each_forwarded_visitor_has_its_own_caps_per_64` (the per-visitor caps).

**4. `--allow-public`, and when not to use it.** The explorer refuses a non-loopback `--bind` unless
`--allow-public` is given. With it, the explorer serves the network directly, without TLS: visitors'
lookups travel in clear text and can be changed on the way. Use it only on a private network, or with a
proxy on another machine that reaches the explorer over a link you trust. Its own limits then count each
visitor's address (IPv6 per /64): keep the defaults (`--rate-limit 20`, `--rate-burst 100`,
`--max-connections-per-address 32`, `--max-requests-per-visitor 16`, `--max-streams-per-visitor 4`).

**5. Say who runs it.** `--operator` (or `LTR_EXPLORER_OPERATOR`) is given in `/api/summary`
(`trust.operator`); the web pages do not show it. Give a name and a
contact where people can report a wrong page.

**6. Check it.** `curl -s https://explorer.example.org/api/health` answers `"ok": true` once the index
has caught up with the node and nothing has been refused, and `/api/summary`'s `trust.rejected` gives the reason when something was. The header shows
the network; on testnet and regtest every page also shows the hatched band, and nothing more about the network.

**What visitors should know (privacy).** Put this, or your own words, where your visitors can read it:
- The operator's server sees every block, transaction and address a visitor looks up, with the visitor's
  IP address and the time. Looking up your own addresses tells the operator which coins are probably
  yours, and links them to your IP address.
- `ltr-explorer` itself writes no access log and keeps no visitor data on disk: it holds visiting
  addresses in memory for the rate limit and the per-visitor caps only (at most 50,000, and those with
  a request or stream open). The reverse proxy may log more: nginx
  writes an access log unless told not to (`access_log off;` above), Caddy only with a `log` directive.
  Say what yours keeps, and for how long.
- The web app loads nothing from other sites (`Content-Security-Policy: default-src 'self'`), sets no
  cookies and sends no analytics; the explorer sends `Referrer-Policy: no-referrer`.
- A visitor who does not want to trust you can run their own explorer next to their own node (above).

## The index
`explorer.redb` holds the active chain as the node reported it:

| Table | Key | Value |
|---|---|---|
| `heights` | height | block hash |
| `blocks` | block hash | header, height, size, weight, tx count, fees, coinbase value |
| `txs` | txid | block hash, height, position in block, serialized size (rows written before the size was kept have none: their block's size bounds it) |
| `outputs` | outpoint | value, lock, height, coinbase flag, spending txid and input (once spent) |
| `addr_stats` | address key | balance, total received, total sent, tx count, UTXO count |
| `addr_txs` | address key ‖ height ‖ position | txid, received, sent |
| `addr_utxos` | address key ‖ outpoint | — |
| `out_stats` | output class (lock version 0–255; 256 malformed) | outputs created and unspent, with their values |
| `unclaimed` | height | units a coinbase could have claimed and did not (only blocks where that is above 0) |
| `buckets` | day number | blocks, work, first and last time, last height and bits, transactions, signatures |
| `reorgs` | sequence number | when the explorer undid blocks, the fork height, and how many |
| `reorg_blocks` | sequence number ‖ n | the n-th block undone (height, hash, time), written with its undo |
| `stamps` | stamp digest ‖ height ‖ position ‖ txid ‖ output | — (one row per transaction that carries a file stamp: see "File stamps") |
| `payouts` | height | the lock of the coinbase output that received the most (the first of equal ones; a data carrier never counts), about 40 bytes; no row for a block whose coinbase has no spendable output (see "Insights", the network page) |
| `meta` | `schema`, `tip`, `totals`, `reorg_open`, `stamps`, `payouts` | totals: coinbase payouts, fees, unclaimed, transactions, inputs, signatures; `reorg_open`: the log entry being written until the next block is applied; `stamps`, `payouts`: the table of that name is complete for this tip |

A block row also keeps the chain work up to it, its signatures, inputs and unclaimed amount. The
insight tables are kept like the others: each block adds to them and each undo takes off exactly what
it added, in the same transaction, so nothing is ever recounted from scratch. The index format is
version 3; an index written by an older explorer is refused at start ("has another index format"):
delete `explorer.redb` and it is rebuilt from the node.

The address key is `SHA-256(encoded lock)`, so P2PQH, multisig and other locks are all indexed.
Spent outputs are kept: transaction pages show input values and addresses, and a reorganisation
undoes a block by reading it from the node again (the node keeps blocks that leave the active
chain). Each block is applied or undone in one redb transaction, so a crash never leaves a half-applied
block. Sync: every `--poll-ms` the explorer compares the node's best block with its own; on a
difference it walks back to the common ancestor, undoes blocks above it (at most `--max-reorg`), and
applies the node's blocks up to the tip.

The mempool is not stored. The explorer keeps the node's mempool in memory (refreshed with the tip,
and also while a block is refused) for the mempool page and for unconfirmed activity on address pages.
What the API reads from it is worked out once per refresh, and only when the mempool changed: the list
order, the totals and fee-rate histogram, which mempool transaction spends each output, and each
address's mempool transactions. A transaction's effect on addresses is worked out when it first
appears and kept while it stays, so no request scans the mempool.

## API
All amounts are integers in base units (1 coin = 100,000,000 units). These are below 2^53, so they are
exact in JavaScript. Hashes and txids are lower-case hex in display order. Errors come back as
`{"error": "<message>"}` with status 400 (bad input), 404 (not found), 429 (over the rate limit or a
visitor's cap, with `Retry-After`) or 503 (node unreachable; or busy, with `Retry-After`).
Responses for confirmed data that cannot change (a block by hash, a transaction confirmed 6+ times)
are cached in memory, bounded by bytes: 32 MB of block transaction lists (none over 4 MB) and 64 MB of
transactions (none over 1 MB; a larger one is read again when asked for). Their `confirmations` field is
recomputed per request.

| Route | Returns |
|---|---|
| `GET /api/summary` | network, tip `{height, hash, time}`, `difficulty` (pow limit ÷ target, as a decimal string), `hashrate` (H/s over the last 120 blocks), `supply`, `mempool {count, vsize, fees}`, `blocks` (latest 10, as in `/api/blocks`), `synced` (the index has caught up with the node), `trust {operator, notice, rejected}` (`operator` is `--operator` or `null`; `notice` says what the explorer checks; `rejected` is why the node's next block is refused, or `null`) |
| `GET /api/blocks?before=<height>&limit=<n≤100>` | `{blocks: [{height, hash, time, tx_count, size, weight, fees, reward}], next}`: newest first, below `before` (default: tip+1); `next` is the `before` for the next page or `null` |
| `GET /api/block/<hash or height>?page=<n>` | header fields (`hash, height, version, previousblockhash, nextblockhash, merkleroot, witnessroot, time, bits, nonce, difficulty`), `confirmations`, `size, weight, tx_count, fees, reward`, `txs` (25 per page: `{txid, fee, value_out, inputs, outputs, coinbase}`), `page`, `pages` |
| `GET /api/tx/<txid>` | `txid, wtxid, version, locktime, size, vsize, weight, coinbase, value_out`, `fee` and `fee_rate` (thousandths of a unit per vbyte, an integer; both `null` for a coinbase); `status` (`{confirmed: true, block_hash, block_height, block_time, confirmations}` or `{confirmed: false, first_seen}`); `vin: [{n, coinbase}]` for a coinbase (its witness data as hex), otherwise `[{n, txid, vout, value?, lock?}]`; `vout: [{n, value, lock, spent_by?: {txid, vin, confirmed}}]` (`spent_by.confirmed` is false for a mempool spender). A `lock` is `{version, type, program, address?}`: `type` is `p2pqh`, `p2pqms`, `p2slh` or `p2hyb` (on a network that activates them, regtest today), `data`, `reserved` or `malformed`, `program` is hex, and `address` is present for the address types |
| `GET /api/address/<address>[?older=<cursor> or ?newer=<cursor>]` | `address, type, balance, received, sent, tx_count, utxo_count`, `txs` (25, newest first: `{txid, height, time, received, sent}`): the newest, or those older or newer than the cursor; `older` and `newer` (the cursors for the next pages either way, `<height>.<place in the block>`, or `null`), `pages` (how many pages the history fills), `pending_count` and `pending` (the newest 100 mempool transactions touching it, newest first: `{txid, time, received, sent}`), `utxos` (up to 100: `{txid, vout, value, height, coinbase}`). Paging is keyed: a page deep in a long history costs the same as the first |
| `GET /api/mempool` | `count, vsize, fees`, `histogram` (`[{min_fee_rate, count, vsize}]`, units/vB buckets 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000+), `txs` (newest 50: `{txid, fee, vsize, fee_rate, time}`) |
| `GET /api/search?q=<text>` | `{type: "block"\|"tx"\|"address", id}` for a height, block hash, txid (confirmed or in the mempool) or address of this network; 404 otherwise |
| `GET /api/stamp/<digest>` | the transactions that stamp a file (see "File stamps"): `digest`, `found`, `stamps` (confirmed first, earliest first: `{txid, vout, confirmed: true, block_height, block_hash, block_time, confirmations}`, then those in the mempool: `{txid, vout, confirmed: false, first_seen, confirmations: 0}`; at most 20), `more` (more confirmed stamps than are listed), `tip_height`. Nothing found is `found: false` with status 200; a digest that is not 64 hex characters is a 400 |
| `GET /api/events` | server-sent events: `block {height, hash}` after a block is indexed, `reorg {height}` after blocks are undone (the new fork point), `mempool {count, vsize}` when the mempool changed (at most once per poll) |
| `GET /api/health` | `{ok, rejected, height, node_height}`: `ok` is true when the index has caught up and no block is refused |
| `GET /api/stats` | the live stats for other sites (see "Live stats"): `schema`, `network`, `as_of`, `synced`, `node_height`, `rejected`, `tip`, `supply`, `utxo_set`, `difficulty`, `hashrate`, `intervals`, `mempool`, `missing`. The only route with CORS (`--cors-origin`) |
| `GET /api/supply` | the supply check (see "Insights"): `height, hash`; `schedule {issued, next_subsidy, initial_subsidy, halving_interval, launch_free_blocks, most_ever}` (`most_ever` is [SUBSIDY-1]'s total); `index {claimed, fees, unclaimed, unclaimed_blocks, data_carrier_value, utxo_value, utxo_count}`; `check {expected_utxo_value, difference, ok}`; `unclaimed` (the latest 50 `{height, unclaimed}`); `node` (`{compared: true, height, hash, utxo_value, utxo_count, fetched_at, difference, count_difference}` or `{compared: false, reason, …}`); `halving` (`null` before block 0 is indexed): `{tip_height, tip_time, target_spacing, next_halving, launch_period}`, `next_halving` `{height, blocks_left, number, subsidy_before, subsidy_after, estimated_time, estimate: true}` or `null` once the subsidy is 0, `launch_period` `{last_free_height, first_paid_height, ended, blocks_left, first_subsidy, estimated_time, estimate: true}` or `null` on a network without one |
| `GET /api/mining?window=<30\|120\|500\|1000>` | `requested` (default 120; any other value is a 400), `window` (blocks measured: `n`, fewer near genesis, as measuring starts at block 1), `hashrate {blocks, work, seconds, hashes_per_second, estimate}` or `null`, `difficulty`, `chain_work`, `target_spacing`, `recent` (oldest first, from block 2 at the earliest: `{height, time, interval, difficulty, tx_count, sigs}`), `intervals {count, mean, median, min, max, buckets: [{label, min, max, count}]}`, `history {bucket_blocks, days, buckets: [{index, from_height, to_height, blocks, first_time, last_time, seconds, work, hashes_per_second, difficulty, txs, sigs}]}` (`days`: buckets the chain has; `buckets`: the newest 90; `work` is the work done in `seconds`) |
| `GET /api/network?window=<30\|120\|500\|1000>` | how the blocks were spread over payout addresses, and what the explorer's node knows of other nodes (see "Insights"): `tip`, `requested` (default 120; any other value is a 400), `window` (blocks counted: `n`, fewer near genesis; block 0 is nobody's), `miners {from_height, to_height, blocks, unattributed, addresses, largest_share, half_count, top}`, `history {bucket_blocks, days, buckets: [{index, from_height, to_height, first_time, last_time, blocks, unattributed, addresses, largest_share, half_count}]}` (the newest 90 days, as `/api/mining`; a day has the figures but no list of addresses), `reorgs` (the answer of `/api/reorgs?limit=5`), `nodes` (`{available: true, known, tried, networks: {ipv4, ipv6, onion, i2p: {known, tried}}, fetched_at}` or `{available: false, reason}`; `known` is the addresses the node has heard of from other nodes, not verified and some of them out of date, `tried` the nodes it has itself connected to, a lower bound on the nodes that can be reached and no census; `reason` is `hidden` when the operator started the explorer with `--no-node-counts`). The window's `top` is at most 10 `{address, type, version, program, blocks, share}` (the lock as `/api/tx` gives it, with the count and its share); `address` is `null` for a lock with no address form. Shares are of `blocks`, three decimal places, rounded down; `half_count` is the fewest addresses that together found more than half of `blocks`, or `null` |
| `GET /api/reorgs?limit=<n≤100>` | `recorded` (ever), `kept` (1,000), `max_reorg`, `deepest_listed`, `reorgs` (newest first: `{seq, time, fork_height, depth, blocks: [{height, hash, time}]}`; `depth` counts every block undone, `blocks` lists the first 100, highest first), `histogram` `{entries, buckets: [{min, max, count}]}`: every kept entry counted by depth in nine fixed ranges (1, 2, 3, 4–6, 7–10, 11–20, 21–50, 51–100, 101 or more, where `max` is `null`) |
| `GET /api/outputs` | `height`, `slh_dsa_active` (versions 0x03 and 0x04 have their ADR 0016 meanings in the next block), `classes` (`[{version, type, created, unspent, spent}]`, each `{count, value}`; `type` is `p2pqh`, `p2pqms`, `p2slh` or `p2hyb` (where active), `data`, `reserved` or `malformed`), `total {created, unspent}`, `txs`, `inputs`, `signatures` |

Block pages also carry `unclaimed`, `sigs` and `work_behind`; a confirmed transaction's `status` carries
`work_behind`: `{hashes, blocks, at_current_rate: {seconds, hours, window} or null, estimate: true}`.
Work and hash counts are decimal strings (they pass 2^53); `hashes_per_second` and `hours` are decimals
with three places, rounded down.

### File stamps
A file stamp is a data-carrier output whose program is `LTRS` ‖ `01` ‖ the file's 32-byte digest,
`SHA256(SHA256("LTR/stamp") ‖ SHA256("LTR/stamp") ‖ file)`: 37 bytes, value 0 (the exact format, the
vectors and how to stamp a file are in docs/WALLET.md, "File stamps"). A program of another length or
version is not a stamp.

The index keeps one `stamps` row per transaction that carries one (its first stamp output, the one
`ltr-wallet-cli stamp` makes), keyed by digest, so a lookup reads only that digest's rows. Rows are added
and taken off with their block, in the same redb transaction as everything else, so a reorganisation moves a
stamp back to the mempool and a fresh rebuild gives the same rows. The cost is bounded by the chain's own
rule: at most one data carrier per standard transaction ([POL-2]), 76 bytes of key per stamp. The `stamps`
mark in `meta` holds the tip the table is complete for, written with the tip by every block applied or
undone. When the explorer opens an index whose mark is missing (written before stamps were kept) or differs
from the tip (an older explorer applied or undid blocks meanwhile, for example after a rollback), it rebuilds
the table from its `outputs` table (data carriers are never spent, so every stamp is there), so no stamp is
missed and none of an undone block stays; the index format stays version 3. Stamps in the mempool are found from
the in-memory mempool, worked out once per refresh like the rest of it.

`GET /api/stamp/<digest>` answers from one snapshot of the index and the mempool: confirmed stamps
first, earliest first (the earliest is the proof that the file existed by that block's time), then pending
ones, at most 20, with `more` when there are more confirmed ones. It is an ordinary read: the same rate
limit, visitor caps and query slots as every other route.

The web app's "Verify a file" page (`/verify-file`) reads a chosen file in the browser, in 4 MiB pieces,
works its digest out there (its own SHA-256, checked against the shared vectors), and sends only the
digest to `/api/stamp/<digest>`; the file is never uploaded. It says found (with the block, its time and
the confirmations, or waiting in the mempool) or not found.

## The wallet service
`--wallet-api` serves what a browser wallet needs from the chain, under `/api/wallet/v1/`, and nothing
it could use to move coins. A web wallet keeps its keys in the browser and asks this service which
transactions touch its addresses: it **sees the addresses a wallet asks about** (as index keys, one per
address: `SHA-256` of the output lock) and never its words or password. The deploy kit serves it on the web
wallet's own origin through Caddy (`wallet.lataris.com`), so there is no CORS on these routes, and nothing
about a request is logged: Caddy keeps no access log, and the explorer logs no key, txid or address (a test
captures every log line at every level while requests of every kind are made, and looks for them). Each
answer is read from one index snapshot and one mempool view, with `Cache-Control: no-store`. Keys travel
in POST bodies only, never in a URL.

| Route | |
|---|---|
| `GET /tip` | `{network, genesis, height, hash, caught_up}`; 503 while the index has no block |
| `POST /history` | body `{keys, since, anchors, after}` |
| `POST /txs` | body `{txids}` |
| `GET /fees` | `{estimated, floor, fast, normal, slow}` |
| `POST /broadcast` | body `{hex}` |

**`/history`.** `keys`: 1 to 200 index keys (64 hexadecimal characters; a repeated key counts once).
`since`: a height or `null`: only transactions in blocks above it. `anchors`: up to 50 `{height, hash}` the
wallet already trusts. `after`: `{height, pos}` from an earlier answer's `next`. Answer:
`{tip: {height, hash}, reorg, history, next, pending, caught_up}`.
- `history`: `{txid, height, pos, time}` oldest first, a transaction touching several keys once, at most 1,000;
  `next` is `{height, pos}` when it was cut (ask again with `after`), else `null`. It is a range scan of
  the address history, so the cost is the entries returned, however long the history is.
- `reorg`: the height of the lowest anchor that is no longer on the active chain, else `null`. The answer is
  then empty: roll back below that height and ask again.
- `pending`: `{txid, time}` of the mempool transactions that pay to or spend from the keys.
- No amounts and no unspent-output lists: the wallet fetches the transactions and works out its own.

**`/txs`.** 1 to 50 txids (once each). Answer: `{txs: [{txid, status, hex?, height?, pos?}], truncated}`,
in the order asked. `status` is `mempool`, `confirmed` (with its block's `height` and `pos`) or `unknown`
(no `hex`). The answer stops at 2 MiB of hexadecimal text and sets `truncated`: what is left out is not listed,
ask for it again. A confirmed transaction is read from the node (four reads at once for every visitor
together; a request waits up to 2 seconds for its turn, then is answered `503` `busy` with `Retry-After`;
the explorer's shared limit on node reads applies as well). Its size is taken from the index before it is
read: a transaction that would pass the answer's cap (after the first) or the visitor's byte budget is not
read at all, and the answer is cut there as before (`truncated`, or `429` `byte_budget` when nothing fits).
For index rows written before sizes were kept, the block's size stands in for the transaction's. That
estimate is taken from the budget before the read, so parallel requests cannot all spend the same budget,
and what it exceeds the exact size by goes back, all of it for a transaction left out, a read that fails
or a request dropped midway.

**`/fees`.** Rates in units per virtual byte, kept for 30 seconds. `floor` is the node's least relay fee rate;
`fast`, `normal` and `slow` are the node's estimates for about 2, 6 and 24 blocks, never below `floor`.
`estimated` is `false` while the node has no confirmation history: the rates are then what the mempool gives,
which is `floor` while it is empty, and a wallet says so and never signs below `floor`.

**`/broadcast`.** `hex` is a transaction of at most 1 MiB. It is decoded first (a coinbase or garbage is
`400` and costs nothing from the limit), then sent with the node credential of role `wallet`
(`--wallet-node-cookie`, used by `src/broadcast.rs` alone; `crates/ltr-rpc/src/access.rs` tests that the rest
of the explorer calls only what `read` allows). Answer `{txid}` (also when the node held it already), or `422`
with `code` `rejected`, `missing_inputs` or `already_confirmed` and the node's `node_code`.

**Errors** are `{error, code}` (and `node_code` when the node refused): `bad_request`, `too_many_keys`,
`too_many_txids`, `too_large` (400); `key_budget`, `byte_budget`, `rate_limited` (429, with `Retry-After`);
`busy` (503, `Retry-After`) and `unavailable` (503: no node, no index yet, or no broadcast credential).

**Limits.** Per visitor (an IPv4 address or an IPv6 /64, as Caddy forwards it): 5 requests a second in bursts of
40 (its own bucket, apart from the explorer's), the explorer's open-request cap, 20,000 keys per 10 minutes (a
restore's 5,000-address gap fits; enumerating addresses does not), 8 MiB of transaction data per minute,
1 broadcast per 10 seconds in bursts of 3. The key, byte and broadcast budgets are also charged to each IPv6
/48 as a whole, with four times a visitor's budget (as the rate limit does): the 65,536 /64s of one /48 do
not get a budget each. The counters live in memory and are forgotten with the visitor.
`cargo test -p ltr-explorer --test wallet` has a test per route and per limit.

## The region hint
`GET /api/region` answers `{"language": "de"}` or `{"language": null}`: the language, among the apps' 13
(`en`, `es`, `pt-BR`, `fr`, `de`, `zh-CN`, `ja`, `it`, `tr`, `ko`, `ru`, `ar`, `sq`), most likely read in the
visitor's country. The website and the web wallet ask it only when the browser's own languages say
nothing, show one line the visitor can ignore, and never rewrite a link. The country comes from a local
DB-IP Lite country file (`--region-db`): no outside service is asked, and the visitor's address is used for
the lookup and dropped (not logged, not kept; the answer is `no-store`). `null` for English-speaking
countries, countries none of the languages belongs to, addresses the file does not place, and **Serbia,
Montenegro and North Macedonia, whose addresses never choose a language**: networks in Kosovo are often
filed under Serbia, and an Albanian reader must not be greeted in Serbian (the same rule as the project's other
sites). Browsers on `--cors-origin` sites may read it.

The file is DB-IP's *IP to Country Lite* database, licensed CC BY 4.0: "IP Geolocation by DB-IP",
https://db-ip.com. The deploy kit fetches it monthly (`lataris-region-refresh.timer`, or the `region-refresh`
container) and the explorer picks up a replaced file within the hour.

## Insights
Every figure is computed from totals the index keeps as it applies
blocks (see "The index"); a request reads a bounded number of rows, never the whole chain, and all of
them in one read transaction, so the figures of one answer come from the same indexed state even while
blocks are being indexed. The mining answer is cached per tip and window (one of the four the page
offers) and carries at most the newest 90 days of history.

**Supply check** (`/supply`). Three numbers that must agree, in exact units:
- *Issued by the schedule:* `Σ subsidy(h)` for blocks 1 to the tip ([SUBSIDY-1], with the launch's free
  period of ADR 0013), computed per era. The genesis block pays nothing (its one output is a data carrier
  of value 0), so block 0 is not counted.
- *The explorer's own index:* the value of every unspent output, added up output by output.
- *The node:* `gettxoutsetinfo`'s total and count, when the node's answer is for the explorer's tip.
  The node reads its whole UTXO set for it (holding its state lock), so the explorer asks at most every
  `--node-utxo-check-secs`, counted from the last attempt whether it worked or not, and only after the
  tip moved; otherwise the page says which block the answer is for and does not compare. The request
  that triggers a refresh waits for it (up to the explorer's 30 s RPC timeout).

Why the first two differ: a coinbase may claim up to the subsidy plus the block's fees ([BLK-11]). What
it leaves is never issued (unclaimed fees are destroyed). Fees otherwise only move coins that exist, and
data carriers hold nothing ([LOCK-1]). So `unspent value = issued − unclaimed − data-carrier value`,
and `/api/supply` shows the difference (0 on a consistent index) and the blocks that left something
unclaimed. A coinbase claiming *more* is refused before indexing (see above). The page also shows the
most that can ever be issued, SPEC [SUBSIDY-1]'s total (every era, less the genesis block and the
launch's free period, which issue nothing).
`/api/summary`'s `supply` is coinbase payouts less fees over the whole chain (equal to the unspent
value, as data carriers hold nothing).

**Next halving** (a countdown on the same page): the next height that is a multiple of the halving
interval, while the subsidy is above 0; the blocks left to it from the tip; the subsidy before and after
(both from the consensus code's own `Params::subsidy`, not worked out again by the explorer); and an
estimated date: the tip's time plus the target spacing for each block still to come. Blocks come by luck
and miners set block times, so the date is labelled an estimate wherever it appears; the height is exact.
Where the network has a free launch period (ADR 0013) and it is still running, the page also counts down
to the first block that pays a subsidy, and says once it is over. The halvings stay at multiples of the
interval: the free period zeroes the subsidy of its blocks and moves nothing.

**Mining and security** (`/mining`).
- *Hash rate:* the work of the last N blocks (`chainwork(tip) − chainwork(tip − N)`, [CHAIN-1]) divided by
  the time from block `tip − N` to the tip, N = 120 by default (30, 500 or 1,000 on the page), and
  `tip − N` is block 1 at the earliest: the genesis block's time is a constant fixed before launch, not
  when anything was mined, so measuring from it would count the wait before launch. Block 1's interval
  is left out of the interval figures for the same reason. Block times are set by miners and intervals
  by luck, so it is labelled an estimate everywhere.
- *Difficulty* per block over the window, and *block intervals* in seven ranges relative to the target
  spacing (0 s or less, up to ¼, ¼–½, ½–1×, 1–2×, 2–4×, over 4×), with mean, median (the lower middle
  value for an even count), shortest and longest. An interval can be negative: [BLK-7] only requires a
  time after the median of the last eleven blocks.
- *History by day:* buckets of one day of blocks at the target spacing (main 1,440, devnet 2,880, regtest
  144; bucket 0 starts at block 1), the newest 90: work, time taken (from the last block of the bucket
  before; bucket 0 from block 1, so its work leaves out block 1's), estimated hash rate, the difficulty
  at its end, transactions and signatures.
- *Reorganisations seen by this explorer:* each time it undoes blocks because its node moved to another
  chain it records when, the fork height and every block undone (height, hash, block time); the newest
  1,000 are kept on disk. These are one node's stale blocks, not the network's. Each undo writes its
  block to the log in the same write transaction, so a crash part way through leaves the blocks undone
  so far in the log, and the next round adds the rest to the same entry; blocks undone with no block
  applied between them make one entry. A histogram counts the kept entries by depth in nine fixed
  ranges (1, 2, 3, 4–6, 7–10, 11–20, 21–50, 51–100 and 101 or more blocks), as a chart and a table. It is
  computed per request from each entry's 16-byte head, never its block list, and holds nine counters
  whatever the number of entries; the log itself is bounded at 1,000.
- *Work behind a confirmation* (block and transaction pages, ADR 0014): `chainwork(tip) −
  chainwork(parent of its block)`, what a rewrite of it would have to redo, in hashes and in hours of the
  network's estimated hash rate over the last 120 blocks. It is not an attack cost: hash power can be
  rented, and nothing on these pages is priced in money.

**Network** (`/network`). How concentrated block finding is, from the chain, and how many nodes this
explorer's node has heard of and connected to. All of it is counts and shares; nothing is a judgment. The page leads with two
figures, the largest share and the fewest addresses that found more than half, for the window chosen
(30, 120, 500 or 1,000 blocks); under them are the ten addresses with most blocks (each linked to its
address page), the largest share and the count for more than half by day, the newest reorganisations
and the node's address counts, in a table with the numbers behind the chart.
- *Who found the blocks:* each block counts for the *payout address* that received the largest output
  of its coinbase (the first when two are equal; a data carrier receives nothing and is never chosen). A
  block whose coinbase has no spendable output counts for nobody (`unattributed`). For a window of N
  blocks (30, 120, 500 or 1,000, the newest, from block 1 at the earliest) and for each of the newest
  90 days the answer gives the blocks, how many distinct addresses found one, the `largest_share` (the largest count over the blocks of the span, three places, rounded
  down) and `half_count`: the fewest addresses that together found *more than half* of the blocks
  (exactly half is not more); the window also gives the ten addresses with most (`top`), a day does
  not. A payout address is not necessarily one operator: a pool pays to one
  address, and one miner can use many. The figures say where the rewards went, not who the miners are.
  The index keeps one row for each block (`payouts`) so that nothing scans the chain: a window reads
  its rows, a day its own, and the answer is cached per tip (the days once for all windows). An index
  made before the table, or moved by an older explorer (the `payouts` mark in `meta` is not the tip),
  has the table rebuilt from its `outputs` table when it is opened, as the stamp table is; the index
  format stays version 3.
- *Reorganisations:* the answer of `/api/reorgs` with the newest five listed, from the same snapshot.
  They are this explorer's, not the network's.
- *Nodes:* the counts of addresses in the address manager of the explorer's own node, read from its
  `gethealth` (role `read`; counts only, never an address), in all and for IPv4, IPv6, Tor and I2P.
  `known` is the addresses the node has heard of from other nodes: they are not verified, and some may
  be out of date. `tried` is the nodes it has itself connected to: a lower bound on the nodes that can
  be reached, not a census. They are asked for at most once a minute, whether the node answered or
  not; `nodes` says `available: false` with the reason when the node runs no P2P service, is older
  than the counts, or has not answered, and with the reason `hidden` when the operator has turned the
  counts off.

Hiding the node's counts. `/api/network` publishes to every visitor two counts from the explorer's own
node (the addresses it has heard of and the nodes it has connected to, in all and for each kind of
network) and nothing else about it: only counts, never an address, and not where the node is. Those
two figures belong to one node at one moment, so a visitor who can read the same figures from a
particular node can tell that this explorer reads from it. An operator who does not want the explorer
to be linkable to a particular node starts it with `--no-node-counts` (or
`LTR_EXPLORER_NO_NODE_COUNTS=1`): it then never asks the node for the counts, `nodes` answers
`{"available": false, "reason": "hidden"}` and the page says it has no counts to show; every other
figure is unchanged.

**Outputs and signatures** (`/outputs`). Outputs created, spent and unspent with their values, by lock
version: P2PQH, P2PQMS, P2SLH (0x03) and hybrid (0x04) where the network has activated ADR 0016 for the
next block (regtest today; main and devnet have no activation height, and whether to set one is an open decision
of ADR 0016), policy trees (0x05) where the network has activated ADR 0019 (every network, from genesis), data
carrier, each reserved version (0x06–0xFF, 0x05 where ADR 0019 is not active, and 0x03 and 0x04 where ADR 0016
is not active), and
malformed (which no valid block holds). Signatures are counted per input from the lock it spends and the
spending block's rules: one for P2PQH, the non-empty signature slots for P2PQMS, where ADR 0016 is
active one (SLH-DSA) for P2SLH and two (ML-DSA-65 and SLH-DSA) for hybrid, none for reserved versions;
per block, per day and in total. Transaction pages take the lock's name from the node's RPC encoding
(`ltr-rpc`), which names 0x03 and 0x04 `p2slh` and `p2hyb` where they are active for the next block.

Every response has `Content-Security-Policy: default-src 'self'; …; frame-ancestors 'none'`,
`X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`. Files under `/assets/` (the web
app's content-hashed bundles) are served `Cache-Control: public, max-age=31536000, immutable`, and
`index.html` is served `no-cache`. Any other path without a file extension serves `index.html`, so
client-side routes work on reload.

## Live stats (`/api/stats`)
A small, stable answer for pages on another origin, such as the website's live figures. Every value comes
from the node this explorer follows: from the blocks it served (each checked as described above, then
indexed) or from its RPC answers. None is estimated from a constant or filled in. A value that is not
known is `null`, and `missing` says why under the same key. The figures of `tip`, `supply`,
`difficulty`, `hashrate` and `intervals` come from one indexed state and are cached per tip.

| Field | Type | Meaning |
|---|---|---|
| `schema` | integer | `1`. A change that removes or renames a field raises it; new fields may appear without a change |
| `network` | string | `main`, `devnet` or `regtest`: the network this explorer and its node are on |
| `as_of` | integer | when this answer was made, Unix seconds on the explorer's clock |
| `synced` | boolean | the index has caught up with the node. While false, the figures are those of the indexed tip, behind the node or stale (node unreachable) |
| `node_height` | integer | the node's height when last seen (0 before it was reached) |
| `rejected` | string or null | why the explorer refuses the node's next block (as in `/api/health`), else `null` |
| `tip` | object or null | `{height, hash, time}` of the indexed tip; `time` is the block's own timestamp, set by its miner |
| `supply` | object or null | `{issued, height}`: units the coinbases of the indexed chain created, that is what they paid out less the fees of their blocks (the subsidies claimed, less any fees left unclaimed, which are destroyed), as of block `height`. The same figure as `/api/summary`'s `supply` |
| `utxo_set` | object or null | the node's own UTXO set totals (`gettxoutsetinfo`): `{total, count, height, hash, fetched_at}`. `height` and `hash` are the tip they are for, which may be older than `tip` (the node is asked at most every `--node-utxo-check-secs`, and only when the tip moved); `fetched_at` is when the explorer asked |
| `difficulty` | object or null | of the tip's header: `{value, bits, hashes_per_block}`. `value` is the proof-of-work limit's target divided by the tip's target (decimal string, three places); `bits` is the compact target as 8 hex digits; `hashes_per_block` is the expected hashes to find one block at that target, `floor(2^256 / (target + 1))` ([CHAIN-1]), as a decimal string |
| `hashrate` | object or null | `{hashes_per_second, blocks, seconds, work, estimate: true}`: the chain work of the newest `blocks` blocks (at most 120, from block 1 at the earliest) divided by the time between the block before them and the tip. An estimate: block times are set by miners. `hashes_per_second` is a decimal string, three places, rounded down; `work` a decimal string |
| `intervals` | object or null | `{blocks, target_spacing, mean, median, min, max}` in seconds over the newest `blocks` intervals (at most 120, from block 2: block 1's interval is the wait from the genesis time to launch). `median` is the lower middle value for an even count; intervals can be 0 or negative, as block times are set by miners; `target_spacing` is the consensus target (60 on main) |
| `mempool` | object or null | `{count, vsize, as_of}`: the node's mempool as last read by the explorer, and when (Unix seconds) |
| `missing` | object | for each `null` field above, why, in one sentence: for example nothing indexed yet, no block after block 1 to measure, the node not asked yet or asking turned off. Empty when nothing is missing |

Before a network has blocks (main, before launch) every chain figure is `null` with its reason. A page
that shows these figures says which network they are for (`network`) and when (`as_of`, `tip.time`), and
shows nothing for a `null` rather than a placeholder number.

**Browsers on another site.** CORS is off by default. `--cors-origin https://site.example` lets that
site's pages read `/api/stats` (only that route): its answers carry
`Access-Control-Allow-Origin: https://site.example` when the request's `Origin` is exactly that, and
`Vary: Origin` always. The request is a simple `GET` (no credentials, no custom headers), so there is no
preflight. It is rate-limited like every `/api/` route, and refusals (429) carry the same header so the
page can tell them from a network failure. A reverse proxy that caches the answer must keep `Vary: Origin`.
The public testnet's explorer (contrib/deploy/README.md) allows the website's origin, `https://lataris.com`, from site.env
(`LTR_EXPLORER_CORS_ORIGIN` in the rendered `explorer.env`); its Caddy keeps the explorer's headers, `Vary: Origin` included,
and caches nothing.

## The web app
`apps/explorer-web` (React, TypeScript, Vite, TanStack Query) uses the shared design system
`apps/ui-kit`. The address page shows the address as a QR code and downloads its history as CSV (`txid`,
block height, UTC time in ISO 8601, received, sent and net in LTR with "." as the decimal point, built in the
browser from the address API, newest first, up to 10,000 rows). The API page (`/api-docs`) documents every route
above and the wallet service, with the DB-IP credit. Pages: home (`/`), blocks (`/blocks`), block (`/block/:id`), transaction (`/tx/:txid`),
address (`/address/:address`), mempool (`/mempool`), insights (`/insights`: supply check `/supply`, mining
and security `/mining?window=`, network `/network?window=`, outputs and signatures `/outputs`), search (the header box and
`/search?q=`), verify a file (`/verify-file`), not found.

Charts are SVG drawn by the app (no chart library): one series each, named by the card's title, so no
legend; hovering shows a mark's value, and every chart has its numbers in a table ("Show the numbers as
a table") for keyboard and screen-reader use. Status is never colour alone (the supply check says
"none" / "check failed", "Matches" / "Does not match"). Charts are drawn in ink: a 1.5 px line, and bars as hairline outlines with 45° hatching (a bar too narrow to hatch is solid ink), so they read the same in both schemes without a colour of their own.
An `EventSource` on `/api/events` refreshes whatever the page shows, and announces new blocks in a
polite live region.

On any network but main the page is marked as a test network without a colour of its own: the layout puts the network on the document (`<html data-network="devnet">`, or
`regtest`, or `other` for a name the app does not know), the kit draws its hatched band across the top,
and the header names the network beside the wordmark. Nothing more is said about the network: no sentence
on its coins or its resets. Main has no band and no name. The mark is never colour
alone: the name says it in words. Neither the server's notice nor its operator line is shown; the only line
under the header is the alert when the explorer refuses what its node served. `src/network.test.ts` checks
the names per network, that the layout shows no network sentence, notice or operator line, and that the
look comes from the kit's band, not from colours of the explorer's own; the end-to-end axe scans check
contrast in both schemes.

Accessibility: landmarks and a skip link, one `h1` per page, real tables with captions and header
scopes, labelled controls, visible focus, colour contrast ≥ 4.5:1 in light and dark schemes,
`prefers-reduced-motion` respected, and nothing that needs a pointer. Responsive: one column under
40 rem, and tables reflow into labelled rows on narrow screens.

Tests: Vitest for formatting (amounts with integer arithmetic, times, hashes, the insight figures, depth
ranges, ordinals and estimated days), the API client, and the network theme (which networks get one, their
names alone, and the colours' contrast). `cargo test -p ltr-explorer` builds a regtest chain by hand (fixed block times, coinbases
that claim less, a data carrier, a reserved version and a multisig output, a payment) and checks every
insight figure against values worked out by hand, then a reorganisation, the log on disk, and agreement
with a fresh rebuild. Other chains check: rates and day buckets measured from block 1 when block 1
comes long after the genesis time; figures read through one snapshot while a block is indexed; a
reorganisation cut short by a restart, logged whole; a reorganisation deeper than 10,000 blocks read
back from the log; P2SLH and hybrid outputs named and their spends' signatures counted (1 and 2);
`most_ever` against [SUBSIDY-1] on every network; a node whose `gettxoutsetinfo` fails is not asked
again within the interval; the halving countdown against the height where `Params::subsidy` actually
changes (found by walking the heights, not by formula) on regtest from several tips, at and around the
boundary, and after the last halving, and on main with its free launch period (two blocks to go, the
last free block at the tip, ended); the reorganisation histogram with entries of depth 1, 1, 2, 5, 100,
101 and 150 (range edges), only the kept 1,000 counted, and every depth in exactly one range.
Playwright end-to-end tests (`apps/explorer-web/e2e`) start a regtest `latarisd`, `ltr-walletd` and
`ltr-explorer` on free ports, mine 101 blocks and make a payment through the wallet, then check every
page, search, live updates (a new mempool transaction and a new block, without reloading), a reorg
(`invalidateblock`), the insight pages (the supply check matches the node, charts and their tables, the
window picker, the reorganisation log and its depth histogram, outputs by type, the work behind a
confirmation), the halving countdown against `/api/supply`, the regtest name, accent and top band on
every page with no network sentence (and after navigating), keyboard use
and the skip link, no horizontal overflow, and an axe scan
(WCAG 2.2 A/AA) of every page. They run in three Chromium projects: desktop, phone (Pixel 7) and
desktop in the dark colour scheme.

```sh
scripts/heavy.sh cargo build -p latarisd -p ltr-walletd -p ltr-explorer
scripts/heavy.sh pnpm --filter @ltr/explorer-web build
cd apps/explorer-web && ../../scripts/heavy.sh pnpm exec playwright test
```
`LTR_E2E_SHOTS=<dir>` also saves a full-page screenshot of every page per project, and
`LTR_E2E_KEEP=1` keeps the run's data directory (with the three processes' logs).
