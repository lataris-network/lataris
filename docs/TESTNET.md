# The testnet

The Lataris testnet is the **devnet network** (SPEC §6.1) run by more than one person: the same genesis
block, rules and ports as the local devnet (`docs/DEVNET.md`), with nodes on different machines. It is for
trying the software, not for keeping anything.

- **Coins on it have no value**, and nobody should sell or buy them. The faucet gives them away.
- **It may be reset at any time.** A change of the devnet's parameters or genesis block (for example after a
  bug fix) starts a new chain, and every balance on the old one is gone.
- **Lataris has not been audited** (`docs/AUDIT.md`). Use passwords and recovery words you use nowhere else.

| | devnet (the testnet) |
|---|---|
| block time | 30 s, ASERT difficulty with a 1,800 s half-life ([DIFF-1]) |
| subsidy, maturity | 5 LTR per block, spendable after 100 blocks |
| addresses | start `tlt1` ([ADDR-1]) |
| ports | P2P 47433, node RPC 47432, wallet service 47434, explorer 47435, faucet 47437 |
| genesis | `dbcd246cb4b8a7b5b1858684ec328938f49e3db4377e05397bdfd246aaeb9f66` |

## What exists and what does not
- **Seed nodes.** They are named: latarisd looks up the testnet's three DNS seeds, `seed1.lataris.com`,
  `seed2.lataris.com` and `seed3.lataris.com` ([P2P-23], `crates/ltr-p2p/src/seeds.rs`), when it knows few
  peers. The project runs them with the deploy kit (contrib/deploy/README.md). While a name does not
  resolve it adds nothing, and a new node needs a peer by hand (`--addnode`). The seeds take up to 200
  connections each; more capacity comes from relays anyone can run (contrib/deploy/README.md, "Run a
  listening node") and from the desktop app's opt-in "accept incoming connections". Fixed seeds, addresses
  compiled into the node, are filled from the servers' addresses before the first public release
  (`contrib/deploy/fixed-seeds.sh`).
  Main's lists stay empty: `docs/LAUNCH.md` asks for three independent seed operators before mainnet.
- **Public faucet, explorer and web wallet.** The deploy kit (`contrib/deploy`, contrib/deploy/README.md) runs
  the explorer at explorer.lataris.com, the faucet at faucet.lataris.com, the web wallet at
  wallet.lataris.com, a mining pool at pool.lataris.com, the website and a status page. The documentation is in the public
  repository, https://github.com/lataris-network/lataris.
- **Mining** is open to anyone with `ltr-miner` (`docs/NODE.md`, "Mining on the devnet", and `docs/MINING.md`).
  A local devnet (`devnet/up.sh` and its compose file) runs its nodes with `--noseeds`, so it stays apart
  from the public testnet, which uses the same network.

## Joining
```sh
scripts/join-testnet.sh --build                                  # finds the testnet through its DNS seeds
scripts/join-testnet.sh --build --addnode <host>:47433           # or also with a peer you know
```
`--build` compiles `latarisd` and `ltr-walletd` (release, `--locked`); later runs can leave it out. The
script starts the node in the background with its data in `~/.lataris/devnet` (`--datadir` moves it), waits
until it answers, and prints how to check it, stop it, and create a wallet:
```sh
target/release/ltr-walletd --network devnet &
target/release/ltr-wallet-cli --network devnet call createwallet -
target/release/ltr-wallet-cli --network devnet call getnewaddress
target/release/lataris-cli --network devnet stop
```
`createwallet -` reads the password from standard input: type a long password of your own (with letters in
it: one made only of digits is read as a number), then Enter and Ctrl-D. That keeps it out of your shell
history and the process list. It prints the 24 recovery words once; write them down.
More flags: `--addnode` repeats (or `LTR_TESTNET_PEERS="a b"`), `--listen` accepts inbound peers on all
addresses (the default is loopback only), `--foreground` keeps the node in the terminal. The script prints
the public faucet and explorer at the end; `LTR_TESTNET_FAUCET_URL` and `LTR_TESTNET_EXPLORER_URL` replace
them with another operator's. Peers can also go in `~/.lataris/lataris.toml` (`[devnet]` table, `addnode = [...]`), so a plain
`latarisd --network devnet` finds them.

## Getting test coins: the faucet
`ltr-faucet` pays a fixed amount (1 LTR by default) to the address you give. There is no account and no email.
Instead:
1. **A proof-of-work stamp.** The page asks for a challenge (16 random bytes, an expiry, the difficulty and
   a tag only the faucet can make) and your browser finds a `nonce` such that
   `SHA-256(challenge ‖ address in lowercase ‖ nonce as 8 bytes little-endian)` starts with 22 zero bits
   while the faucet is quiet, more while it is busy (below): the challenge names the number. 22 bits is about
   four million hashes on average, in a Web Worker; how long that takes depends on the device, and it has not
   been measured in a browser yet. A challenge pays once, and expires after 10 minutes. This costs a script
   almost nothing on a fast machine: it slows down floods, it does not stop them. The limits below are what
   bound the faucet's losses.

   **The difficulty rises with the hour's claims.** The faucet adds up what the claims of the last hour took
   (the same sum the hourly budget counts) and sets the difficulty from it: the base (`--pow-bits`, 22) while
   that is under a quarter of the hourly budget, then 2 bits more for each further quarter (24, 26, 28 with
   the defaults), never above `--pow-max-bits` (28). Each bit doubles the work, so 28 bits is 64 times the
   quiet cost. A claim that crosses a quarter raises it for the next challenge at once; as claims age out of
   the hour it falls back (read again at most every 5 seconds). A challenge carries its difficulty under the
   tag, so a client cannot lower it, and a claim whose challenge asks for less than the difficulty in force
   when the claim arrives is refused with `stamp_raised`: challenges collected while the faucet was quiet
   cannot be spent cheaply once it is busy. A client that gets `stamp_raised` fetches a new challenge and
   solves it again (the page does this once by itself).
2. **Limits**, kept on disk, so a restart does not reset them: 1 claim per address and 3 per client network
   (an IPv4 address, or an IPv6 /64) per 24 hours; 12 per IPv6 /48 per 24 hours, from all its /64s together
   (one holder of a /48 has 65,536 /64s); and at most 30 LTR for everyone together per hour. Within that
   hour, one IPv4 /24 may take at most 10% of the budget, one IPv6 /40 10% and one IPv6 /32 25% (3, 3 and 7
   claims with the defaults; at least one claim each), so one holder of a /24 (256 addresses) or of a block of
   IPv6 /48s cannot spend the whole budget alone.
3. **Batched payouts.** Claims are queued; once a minute one transaction pays every queued claim (up to 50).
   The next transaction is built only once a block holds the previous one.

The page shows the claim as *queued*, then *sending* with the transaction id (linked to the operator's
explorer, if one is set) once the faucet has signed and recorded the transaction, and *paid* once the
faucet's wallet sees it in a block. *Sending* means signed and being broadcast, with no block holding it
yet: it does not mean that a node has accepted it. While the node refuses it or does not answer, the page
says so under the claim and in "How this faucet works". A transaction the mempool drops before a block takes
it (expiry, eviction, a restart of the node) is broadcast again, unchanged, and the claim stays *sending*
meanwhile. A transaction that waits in the mempool for 30 minutes (for example while the mempool is full of
transactions paying more) is replaced by one paying twice its fee rate, at most 50 units/vB and at most three
times per batch (below).

### API
| Request | Answer |
|---|---|
| `GET /api/challenge` | `{challenge, bits, expires_at, expires_in}` |
| `POST /api/claim` `{address, challenge, nonce}`, with `Content-Type: application/json` | `202 {id, status: "queued", address, amount, …}`; `400 {error, reason}` for a bad address or stamp (`stamp_difficulty`, `stamp_expired`, `stamp_reused`, `stamp_unknown`, `stamp_malformed`, and `stamp_raised` when the difficulty rose after the challenge was issued: fetch a new challenge and solve again); `403 {error, reason: "cross_site"}` when a browser says the request comes from another site's page (`Sec-Fetch-Site`); `415 {error, reason: "content_type"}` for any other content type; `429 {error, reason, retry_after}` for a limit (`limit_address`, `limit_network` for the client's network or its IPv6 /48, `limit_share` for its IPv4 /24 or IPv6 /40 or /32 once that has taken its share of the hour's budget, `limit_budget`, `rate` also when the visitor already has its fill of requests open); `408 {error, reason: "timeout"}` for a body that takes more than 10 seconds to arrive; `413 {error, reason: "too_large"}` for a body over 4 KiB; `503 {error, reason: "busy"}` when a million unexpired challenges have been used |
| `GET /api/claim/{id}` | `{id, status, address, amount, created, txid}`; `status` is `queued`, `sending` (in a transaction no block holds yet) or `paid` (in a block) |
| `GET /api/status` | network, amount; the difficulty: `pow_bits` (in force now), `pow_bits_base` and `pow_bits_max`; `limits` (`per_address`, `per_network`, `per_ipv6_48`, the window, the hourly budget, and the claims per hour one IPv4 /24, IPv6 /40 and IPv6 /32 may make: `per_ipv4_24_hour`, `per_ipv6_40_hour`, `per_ipv6_32_hour`) and what was claimed in the last hour; the queue, the faucet's confirmed balance and an address that pays it back; `explorer_url`, `wallet_url` and `download_url` (the explorer, the web wallet and the desktop wallet's download page that the page links to; `null` when not set: `--explorer-url`, `--web-wallet-url`, `--download-url`) |
| `GET /api/health` | `{ok: true}` |

Every error, the HTTP server's own (a path it cannot decode, a method a route does not take) included, is
answered as `{error, reason}` with a plain message; internal details (the wallet's or the node's words, the
database's) go to the operator's log only. One visitor (an IPv4 address or IPv6 /64) may have 4 API requests
open at once, and one IPv4 /24 or IPv6 /48 16; further requests are refused at once with `429` (`rate`).

`nonce` may be a JSON integer or a decimal string (JavaScript numbers are exact only below 2^53).
`ltr_faucet::stamp::solve` computes a stamp in Rust, for scripts. The JSON content type is required so that
another site's page cannot make its visitors' browsers claim for it: a browser sends that type to another
origin only after a CORS preflight, which the faucet never grants, while a plain-text body or a form needs
none.

## Running a faucet
The faucet pays from a wallet held by an `ltr-walletd` of its own, which follows a testnet node. It talks
to the wallet service over its JSON-RPC API with the service's cookie (`--wallet-cookie`, default
`<datadir>/devnet/wallet/.cookie`), and unlocks the wallet for two minutes before each payout with the
password in `--wallet-password-file`. Neither reaches visitors. It refuses to start on main.
```sh
target/release/latarisd --network devnet --addnode <host>:47433 &
target/release/ltr-walletd --network devnet &
umask 077; printf 'ltr-%s' "$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')" > ~/.lataris/faucet.password
target/release/ltr-wallet-cli --network devnet call createwallet - < ~/.lataris/faucet.password   # 24 words, once
target/release/ltr-faucet --network devnet --wallet-password-file ~/.lataris/faucet.password \
  --web-dir apps/faucet-web/dist --explorer-url https://explorer.example/
```
(`pnpm --filter @ltr/faucet-web build` writes `apps/faucet-web/dist`.) It serves `http://127.0.0.1:47437/`.
To fund it, mine to its wallet (`ltr-miner --network devnet --address <an address of the faucet's wallet>`)
or send it coins; `/api/status` shows an address. Coinbase coins can be spent after 100 blocks.

Settings (flag, environment variable, default):

| | |
|---|---|
| `--amount`, `LTR_FAUCET_AMOUNT` | LTR per claim, `1`; at most the hourly budget, or the faucet refuses to start |
| `--pow-bits`, `LTR_FAUCET_POW_BITS` | stamp difficulty while the faucet is quiet, `22` (8–32; each bit doubles the work) |
| `--pow-max-bits`, `LTR_FAUCET_POW_MAX_BITS` | the most the difficulty rises to while the hour's claims use up the budget (2 bits per quarter used), `28` (8–32). Equal to `--pow-bits`: a fixed difficulty. Below `--pow-bits`, the faucet refuses to start, so a `--pow-bits` above 28 needs a `--pow-max-bits` at least as high |
| `--per-address`, `--per-network` (`LTR_FAUCET_PER_ADDRESS`, `LTR_FAUCET_PER_NETWORK`) | claims per 24 h per address and per client network (an IPv4 address or an IPv6 /64), `1` and `3` |
| `--per-ipv6-48`, `LTR_FAUCET_PER_IPV6_48` | claims per 24 h per IPv6 /48, all its /64s together; default four times `--per-network` (`12`) |
| `--hourly-budget`, `LTR_FAUCET_HOURLY_BUDGET` | LTR per hour for everyone, `30` |
| `--share-ipv4-24`, `--share-ipv6-40`, `--share-ipv6-32` (`LTR_FAUCET_SHARE_IPV4_24`, `LTR_FAUCET_SHARE_IPV6_40`, `LTR_FAUCET_SHARE_IPV6_32`) | percent of the hourly budget the claims of one IPv4 /24, IPv6 /40 and IPv6 /32 may take in an hour, `10`, `10` and `25` (1–100; at least one claim) |
| `--batch-secs`, `--batch-max` | payout interval `60` s, claims per transaction `50` |
| `--fee-rate` | units/vB (default: the wallet's estimate) |
| `--bump-after-secs`, `--max-fee-rate` (`LTR_FAUCET_BUMP_AFTER_SECS`, `LTR_FAUCET_MAX_FEE_RATE`) | a payout waiting in the mempool this long is replaced at twice its fee rate, `1800` s (60–86,400); the highest fee rate a replacement pays, `50` units/vB (1–100, the wallet service signs up to 100 without an override; not below `--fee-rate`) |
| `--bind`, `--port`, `--allow-public` | loopback, 47437; any other address needs `--allow-public` |
| `--rate-limit`, `--rate-burst`, `--max-connections`, `--max-connections-per-address` (`LTR_FAUCET_MAX_CONNECTIONS_PER_ADDRESS`) | per-visitor request and connection limits, as the explorer's (`5`/s, `20`, `256`, `16`). The connection cap counts the connecting address, which behind a reverse proxy is the proxy's: set `--max-connections-per-address 0` there (the kits below do) |
| `--max-open-per-visitor`, `LTR_FAUCET_MAX_OPEN_PER_VISITOR` | API requests one visitor (an IPv4 address or IPv6 /64) may have open at once, `4`; one IPv4 /24 or IPv6 /48 four times that (0: no cap). Behind a reverse proxy it needs `--real-ip-header` |
| `--body-secs`, `LTR_FAUCET_BODY_SECS` | seconds a claim's body may take to arrive, `10` (1–120) |
| `--real-ip-header`, `--trusted-proxy` | behind a reverse proxy: the header it sets (`X-Forwarded-For`: its last entry is used) and its address (default loopback). Without them every visitor shares the proxy's address, and so its limits |
| `--explorer-url`, `--operator` | shown on the page; an empty explorer URL means no links |
| `--abandon-batch <txid>` | give up a stuck pending batch and queue its claims again (below); only after checking by hand |

**Paying a claim at most once.** Its state is one redb file, `<datadir>/devnet/faucet/faucet.redb`. A claim
is checked against the limits and recorded in one write. A payout is built in three steps: the wallet service
selects coins (`createpslt`), signs (`signpslt`) and finalizes without broadcasting (`finalizepslt`), so the
txid is known. The signed transaction is recorded as the *pending batch* before it is broadcast, and stays
pending until the faucet's wallet sees it in a block. Until then no new transaction is built. After a crash,
when the broadcast got no answer, or when the mempool dropped it, the same transaction is broadcast again. A
transaction that is broadcast twice is still one payment.

A refusal from the node does not prove that a transaction can never confirm: it may still be in other nodes'
mempools, or already in a block the wallet has not seen yet with its outputs spent ("missing or spent
inputs"). So the claims of a refused batch are never put back in the queue. When the node refuses it in two
rounds, a minute apart, the faucet signs a **replacement** that pays the same claims and spends every coin the
refused transaction spends (and more, if the fee needs them). Two transactions that spend the same coin
cannot both confirm, and each replacement spends every coin of the one before it, so at most one version of a
batch can ever confirm, and whichever does pays the same claims. The faucet watches every version and settles
the batch on the one a block takes. A replacement at the same fee rate may be refused again; `--fee-rate` or
the wallet's estimate sets it. After four versions (the first and three replacements) the faucet signs no
more: a node that refuses all of them refuses for a lasting reason, most often a `--fee-rate` below its
minimum relay fee. Each round still broadcasts the latest version and, while it is refused, fails with a
message in the log; `/api/status` and the page say that payouts are failing. Raise the fee rate (or fix the
node) and restart the faucet: a version the node then accepts pays the claims. A version still refused
after that is the case below.

**A payout that waits too long.** A transaction can sit in the mempool without a block taking it, for example
while the mempool is full of transactions paying a higher fee rate. When the latest version of a batch has
waited `--bump-after-secs` (30 minutes) since it was signed, the faucet signs a replacement as above, at twice
its fee rate (at least one more), never above `--max-fee-rate` (50 units/vB); the node takes it in place of
the waiting one, and the wait starts again. These replacements count toward the same four versions, so a
batch is bumped three times at most (from the wallet's estimate of 1 unit/vB: 2, 4, 8). A bump the wallet
cannot build is tried again after another interval; one the node refuses leaves the waiting version in
charge, and the next bump doubles the refused one's rate. The rate of each version is recorded with the
batch.

When the wallet cannot build a replacement (a coin of the batch has been spent by some other transaction, for
example by the same wallet used elsewhere), the round fails and the batch stays pending: the faucet pays
nothing more until the operator acts. If an explorer shows that one of the batch's coins is spent by a
transaction that is none of its versions (the log lists them), no version can confirm any more, and
`ltr-faucet --abandon-batch <txid>` (any version's txid) puts its claims back in the queue at the next start.
Check this first: abandoning a batch one of whose versions can still confirm pays its claims twice.

Paid claims are forgotten after 7 days.

## The public deployment
The project's own servers for the testnet (seeds, explorer, faucet, pool, website, status) are deployed with
the kit in `contrib/deploy`, from one settings file, `contrib/deploy/site.env`: contrib/deploy/README.md is
its operator guide. The wallet at wallet.lataris.com, its wallet service and the language hint are part of it (docs/EXPLORER.md).
The faucet's page links to the web wallet and to the download page, and takes `?address=<address>` to fill
its address field. The two sections below are the smaller kit for anyone who runs a faucet and an explorer
of their own on one machine.

## Deploying with Docker Compose
`contrib/deploy/docker-compose.yml` runs a testnet node, a wallet service for the faucet, the faucet and the
explorer. The image (`contrib/deploy/Dockerfile`) is built from source in three stages: Rust (the toolchain
`rust-toolchain.toml` pins, `--locked`, paths remapped as for releases), the web apps (`pnpm install
--frozen-lockfile`), and a `debian:trixie-slim` runtime (the image also holds `ltr-pool` and the wallet's
page, and the Dockerfile has two more targets, `caddy` and `pos`, which the public deployment uses). The programs run as an unprivileged user, with a
read-only root file system, no capabilities and `no-new-privileges`. Nothing secret is in the image.
```sh
cp contrib/deploy/lataris.toml my-testnet.toml          # add peers: addnode = ["host:47433"]
LTR_NODE_CONF=$PWD/my-testnet.toml docker compose -f contrib/deploy/docker-compose.yml up -d --build
docker compose -f contrib/deploy/docker-compose.yml --profile mining up -d    # also mine, paying the faucet
docker compose -f contrib/deploy/docker-compose.yml down       # -v also deletes the chain and the wallets
```
- **Ports.** The explorer (47435) and the faucet (47437) are published on 127.0.0.1, for a reverse proxy
  with TLS in front. P2P (47433) is published on 127.0.0.1 too, unless `LTR_P2P_BIND=0.0.0.0` lets other
  nodes connect. The node's RPC and the wallet service are never published. `LTR_EXPLORER_BIND`,
  `LTR_FAUCET_BIND` and the `*_PORT` variables move them.
- **The faucet's wallet.** On first start the one-shot service `faucet-init` creates it. It draws a random
  password, which it keeps in the `secrets` volume, the only secret the faucet container mounts. The 24
  words (`wallet.created.json`) go to the `recovery` volume, which only `faucet-init` mounts, so a
  compromise of the internet-facing faucet does not give them away (an older kit's words in `secrets` are
  moved there on the next start). Whoever can read either volume can spend the faucet's coins: copy the
  words somewhere safe (`docker compose cp faucet-init:/recovery/wallet.created.json .` while it exists,
  or a container that mounts the volume) and keep both volumes to yourself.
- **Settings.** `LTR_EXPLORER_PUBLIC_URL` (the explorer's public address, which the page links
  transactions to; unset, it links none), `LTR_OPERATOR`, `LTR_FAUCET_AMOUNT`, `LTR_FAUCET_HOURLY_BUDGET`,
  `LTR_FAUCET_POW_BITS`, `LTR_MINER_THREADS`. Behind a reverse proxy that is not on the container network,
  set `LTR_FAUCET_REAL_IP_HEADER` and `LTR_FAUCET_TRUSTED_PROXIES` (and `LTR_EXPLORER_REAL_IP_HEADER` and
  `LTR_EXPLORER_TRUSTED_PROXIES` for the explorer) to the address it reaches them from.
  With Docker's port publishing that is usually the network's gateway. Since every connection then comes from
  that one address, the faucet and the explorer run with `--max-connections-per-address=0` (no cap per
  address; the total of 256 still applies).
- **RPC users.** The node's admin cookie stays in the node's own volume. On every `up` the one-shot service
  `rpc-init` reads your settings file (`LTR_NODE_CONF`), adds an `rpcauth` user for each client (the
  explorer `read`, the wallet service `wallet`, the miner `mining`) and gives each client only its own
  password, in a volume no other container mounts. A user that exists keeps its password.
- **Reproducibility.** The base images are build arguments (`RUST_IMAGE`, `NODE_IMAGE`, `BASE_IMAGE`,
  `CADDY_IMAGE`), pinned by digest (`image:tag@sha256:…`). The image has not been rebuilt twice and
  compared yet: `scripts/repro.sh` covers the host build, not this one.

## Deploying with systemd
`contrib/deploy/systemd/` has a unit for each program. The node runs as the system user `lataris`, with its
state in `/var/lib/lataris`; the explorer, which parses requests from anyone, as `lataris-explorer`, with its
index in `/var/lib/lataris-explorer`; the wallet service and the faucet as `lataris-faucet`, with theirs in
`/var/lib/lataris-faucet` (`lataris.sysusers.conf`). So the explorer cannot read the node's data, the
faucet's wallet, the wallet service's cookie or the wallet password. Each service reaches the node as an RPC
user of its own, with the least role that works (the explorer: `read`; the wallet service: `wallet`; a miner
or a pool: `mining`): its password is in a root-only file, `/etc/lataris/rpc/<name>`, which systemd hands to
that unit alone (`LoadCredential=`, read with `--node-cookie`), and the node's settings hold only salted
hashes (`rpcauth`). `contrib/deploy/rpc-credentials.sh` draws the passwords and writes the node's settings.
The node's administrator has a fixed user and password in `/etc/lataris/node-rpc.env` (root-only), so
`lataris-cli` needs `--rpcuser`/`--rpcpassword` for this node. The units are hardened: `ProtectSystem=strict`,
`ProtectHome`, `PrivateTmp`, `PrivateDevices`, `NoNewPrivileges`, no capabilities, a system-call filter,
`MemoryDenyWriteExecute`, address families limited to IP and Unix sockets, and `UMask=0077`.
`systemd-analyze security` rates the faucet's unit 1.4 ("OK"). Everything listens on loopback.
```sh
sudo install -m 0755 target/release/{latarisd,lataris-cli,ltr-walletd,ltr-wallet-cli,ltr-explorer,ltr-faucet} /usr/local/bin/
sudo install -d /usr/local/share/lataris
sudo cp -r apps/explorer-web/dist /usr/local/share/lataris/explorer-web
sudo cp -r apps/faucet-web/dist /usr/local/share/lataris/faucet-web
sudo install -m 0644 contrib/deploy/systemd/lataris.sysusers.conf /etc/sysusers.d/lataris.conf
sudo systemd-sysusers
sudo install -m 0644 contrib/deploy/systemd/*.service /etc/systemd/system/
sudo install -d -m 0755 /etc/lataris
sudo sh -c 'umask 077; printf "LTR_RPCUSER=lataris\nLTR_RPCPASSWORD=%s\n" "$(head -c 24 /dev/urandom | od -An -tx1 | tr -d " \n")" > /etc/lataris/node-rpc.env'
# The explorer's and the wallet service's RPC users, and the node's settings with their hashes (--conf).
sudo contrib/deploy/rpc-credentials.sh --dir /etc/lataris/rpc --conf-in contrib/deploy/lataris.toml \
  --conf-out /etc/lataris/lataris.toml --conf-group lataris explorer:read walletd:wallet
sudo sh -c 'umask 027; head -c 24 /dev/urandom | od -An -tx1 | tr -d " \n" > /etc/lataris/faucet-wallet.password'
sudo chgrp lataris-faucet /etc/lataris/faucet-wallet.password
sudo install -d -o lataris -g lataris -m 0700 /var/lib/lataris
sudo install -d -o lataris-faucet -g lataris-faucet -m 0700 /var/lib/lataris-faucet
sudo -u lataris-faucet ltr-wallet-cli --network devnet --datadir /var/lib/lataris-faucet \
  --password-file /etc/lataris/faucet-wallet.password create        # prints the 24 words once
sudo chmod 0600 /etc/lataris/faucet-wallet.password
sudo chgrp root /etc/lataris/faucet-wallet.password
sudo systemctl daemon-reload
sudo systemctl enable --now lataris-node lataris-walletd lataris-explorer lataris-faucet
```
The faucet's unit gets the password as a systemd credential (`LoadCredential=`), never in its environment
or on its command line. The last `chmod`/`chgrp` leave the password file to root alone once the wallet
exists, so no service user can read it directly; only the faucet gets its copy. Optional settings go in
`/etc/lataris/faucet.env` and `/etc/lataris/explorer.env` (`LTR_FAUCET_*`, `LTR_EXPLORER_*`). Put a reverse proxy with TLS in front of 47435 and 47437, and give
both `X-Forwarded-For` as the header with the visitor's address (`LTR_FAUCET_REAL_IP_HEADER`,
`LTR_EXPLORER_REAL_IP_HEADER`; the proxy is on loopback, which is trusted by default), so their limits
count each visitor. Both units run with `--max-connections-per-address=0`: they listen on loopback, so every connection
comes from the proxy, and a cap per address would close the 17th request in flight (the explorer's: the 33rd)
for everyone. The total connection cap still applies.

## How it is tested
- `cargo test -p ltr-faucet` and `cargo clippy -p ltr-faucet --all-targets -- -D warnings`. The unit tests
  cover the stamp (valid, below the difficulty, bound to its address, reused, expired, forged, issued before a
  restart, from an easier faucet, issued before the difficulty rose, the bounded set of used challenges, a
  vector shared with the web app), the difficulty (rising by quarters of the budget to its cap, falling back
  as claims age out of the hour), the limits (per address, per network with IPv6 by /64 and IPv4-mapped
  addresses, per IPv6 /48, the hourly budget, the share of it one IPv4 /24, IPv6 /40 or /32 may take: a /24's
  254 addresses or a /40's 256 /48s get a tenth of it), the settings (`--pow-max-bits` below `--pow-bits`
  refused, `--fee-rate` above `--max-fee-rate` refused), batching,
  a payout counted as paid only once a block holds it and broadcast again after the mempool dropped it,
  broadcasts with no answer, a refused batch replaced by versions that spend every coin of the one before
  and settled on the version a block takes, at most four versions of a batch, a replacement the wallet
  cannot build, a payout waiting in the mempool replaced at twice its fee rate up to the cap of rate and
  versions (a bump the wallet cannot build waits an interval; one the node refuses leaves the waiting version
  in charge), a restart with a pending batch, and the content-type and `Sec-Fetch-Site` checks. Over HTTP:
  a claim body sent a byte at a time is answered `408` at the deadline, a visitor with its fill of requests
  open is refused until one ends, and the server's own errors (an undecodable path, a wrong method, a body
  over 4 KiB) reach the visitor as `{error, reason}` without internal wording.
- Its integration tests run a regtest node and `ltr-walletd` in the same process. One claims over HTTP, is
  refused by each limit, has three claims sent in one transaction and paid once a block holds it, and
  settles a batch recorded before a restart, paying it once. One has a node that refuses a low-fee batch
  twice and checks that the replacement spends the same coins, is never requeued and pays once. One posts
  claims as another site's page could (plain text, a form, a cross-site `Sec-Fetch-Site`) and has them
  refused. Others check that the binary refuses main and an amount above the hourly budget, that the compose
  file and the systemd units lift the per-address connection cap, that no service but `faucet-init` mounts
  the volume with the recovery words, that the wallet service and the faucet run as a user apart from the
  node and the explorer, and that no wallet password is put on a command line.
- `apps/faucet-web`: `typecheck`, `test` (Vitest: SHA-256 against Node's, the stamp vector, every address
  vector in `testdata/consensus/rules.json`) and `build`.
- Not covered by an automated test: the faucet page in a browser (no end-to-end or accessibility test), and
  `scripts/join-testnet.sh --build`.
- `contrib/deploy/check.sh` checks the deploy kit without servers: `docker compose config` for the compose
  files, `systemd-analyze verify` and `systemd-analyze security` for the units, and the rest that
  contrib/deploy/README.md, "Checking the kit", lists.
