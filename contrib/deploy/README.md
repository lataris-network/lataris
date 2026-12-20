# Running the Lataris public services

This guide is for the operator of Lataris: the main network (docs/LAUNCH.md) and the public testnet, the devnet
network (docs/TESTNET.md), each with seed nodes, an explorer, the browser wallet's site, a mining pool, a status
page and, on main, the website; the testnet also has a faucet and a demo swap maker (docs/MAKER.md). Everything it
uses is in `contrib/deploy/`; every name and address is a setting, so anyone can run it on their own servers.

The project's documentation is not served by this kit: it lives in the public repository,
https://github.com/lataris-network/lataris, where the website's documentation links point.

| | |
|---|---|
| Main's settings, the testnet's settings | `contrib/deploy/site.env`, `contrib/deploy/site.testnet.env` |
| Rendering each machine's configuration | `contrib/deploy/render.sh` |
| Provisioning a fresh Debian 12 or 13 server | `contrib/deploy/provision.sh` |
| Templates (Caddy, nftables, latarisd, ltr-maker, Prometheus, the status probe) | `contrib/deploy/templates/` |
| systemd units and drop-ins | `contrib/deploy/systemd/` |
| SSH: sshd's drop-in, the lock-out guards | `contrib/deploy/ssh/`, `contrib/deploy/ssh-guard.sh` |
| The services' RPC credentials | `contrib/deploy/rpc-credentials.sh` |
| The Docker variant | `contrib/deploy/roles.compose.yml`, `contrib/deploy/Dockerfile`, `contrib/deploy/docker-secrets.sh` |
| Backups, the faucet's and the maker's recovery words | `contrib/deploy/backup/`, `contrib/deploy/take-faucet-words.sh` |
| The staging rehearsals (regtest, and main) and their smoke test | `contrib/deploy/staging/`, `scripts/staging_smoke.sh` |
| The language hint's country file (monthly) | `contrib/deploy/region/`, `systemd/lataris-region-refresh.*` |
| Incident notes and the heartbeat of the status page | `contrib/deploy/status/` |
| A relay anyone can run | `contrib/deploy/relay/relay.toml` |
| The ADR 0011 measurement | `contrib/deploy/adr0011/` |
| Static checks of all of it | `contrib/deploy/check.sh` |

## The owner's runbook
Step by step, from nothing to main and the testnet live. Each step ends with the check that says it worked; do not
go on until it passes. The sections after this one are the reference for each part (the machines, the roles, secrets,
backups, upgrades, incidents).

### 0. What you decide, and what you bring
- **The two networks share the three seed servers.** `seed1.lataris.com`, `seed2…` and `seed3…` are compiled into
  latarisd for both networks (`crates/ltr-p2p/src/seeds.rs`): each seed server runs a node of main (P2P 47333) and
  a node of the testnet (47433). Everything else may share those servers or not. This runbook's default is the
  smallest set: **five servers**, each running main and, beside it, the testnet (the testnet's units, users and
  directories carry `-testnet`, so nothing of main's is touched; `INSTANCE=testnet`, below). Native units only.
  Using other servers for the testnet's explorer, faucet, maker, pool or status page is the alternative ("Both
  networks, other layouts").
- **A domain** and its DNS (`lataris.com` in the settings; change `DOMAIN` and every host name below it for another).
- **Servers**: Debian 12 or 13, SSH as root (or a sudo user) **by key**, in three regions for the seeds (ADR 0011).
  To start on **one server** instead, read "One server to start" below first.
- **Two release keys** in `contrib/release-signers` (docs/RELEASE.md, "Keys") on two maintainers' machines, and a
  release signed by both.
- **Values for the settings** (step 3), and the secrets you keep offline: the age key for backups, the metrics
  password, the faucet's and the maker's recovery words (shown once, step 9).
- **No paid service is needed.** Certificates are Let's Encrypt's; the maker's Bitcoin side is a signet node you run;
  its Ethereum side uses public Sepolia operators.

### One server to start
Every public service of both networks on one machine: the smallest launch, at the cost named under "What one server
gives up". Steps 3 to 11 apply as written, with the differences below; steps 1 and 2 are replaced by this section.

**The server.** One Debian 12 or 13 server, SSH as root by key, with an IPv4 address that stays its own (the fixed
seeds compile it in, step 4). Recommended: 6 vCPU, 12 GB of memory, 100 GB SSD; 8 GB carries the usual load without the demo
maker, but not both seeds flooded at once ("Memory and disk", below).

**The settings** (step 3: the required values, and these lines):

| File | Lines |
|---|---|
| `site.env` (main) | `MACHINES=seed1+explorer+pool+website+status`, `TESTNET_ALONGSIDE=yes`, `MONITOR_SOURCES=` (empty: Prometheus reads this server's two nodes on loopback, so no metrics site is opened and no metrics password is needed), `ALERT_MIN_PEERS=1` (there is no second seed to connect to) |
| `site.testnet.env` (the testnet beside main) | `MACHINES=seed1+explorer+faucet+maker+pool`, `INSTANCE=testnet` (as shipped), `MINER_THREADS=0` (nothing on the server mines) |

Without the demo maker (an 8 GB server): `MACHINES=seed1+explorer+faucet+pool` in the testnet's file; its settings and
its DNS record are then unused. Without the pool: leave `+pool` out of both lines (then no `POOL_ADDRESS` and no pool
records).

**DNS** (every name to the one server; `<server>` is its address, AAAA only if it has IPv6):

| Name | Type | Value |
|---|---|---|
| `lataris.com` | A, AAAA | `<server>` |
| `www.lataris.com`, `status.lataris.com` | CNAME | `lataris.com` |
| `explorer.lataris.com`, `wallet.lataris.com`, `pool.lataris.com` | A, AAAA | `<server>` |
| `testnet-explorer.lataris.com`, `testnet-wallet.lataris.com`, `faucet.lataris.com`, `testnet-faucet.lataris.com`, `testnet-maker.lataris.com`, `testnet-pool.lataris.com` | A, AAAA | `<server>` |
| `seed1.lataris.com`, `seed2.lataris.com`, `seed3.lataris.com` | A | `<server>` (IPv4 only) |
| `lataris.com` | CAA | as in step 2 |

The three seed names are the DNS seeds compiled into latarisd; all three answer with this server until seed servers of
their own take over two of them. Only `seed1` has a site on 443 (its redirect); nothing uses HTTPS on the other two.
`contrib/deploy/fixed-seeds.sh` (step 4) lists the server's address once for each network.

**Render and provision** (step 7): the machine is called `seed1` (a machine is named after its first role); main
first, then the testnet on the same server, without `--metrics-password-file`:
```sh
contrib/deploy/render.sh --env contrib/deploy/site.env --out contrib/deploy/out-main
contrib/deploy/render.sh --env contrib/deploy/site.testnet.env --out contrib/deploy/out-testnet
contrib/deploy/provision.sh --rendered out-main/seed1 --release R       # on the server: packages, firewall, SSH, Caddy, main
contrib/deploy/provision.sh --rendered out-testnet/seed1 --release R    # then the testnet beside it
```

**Nothing on the server mines.** Some hosts forbid cryptocurrency mining on their servers. With
`MINER_THREADS=0` the faucet's miner is off, and blocks are mined on your own computer, which runs a node of its own that
finds the server by the seed names:
```sh
latarisd --network main                                     # a node of main (keep it running)
ltr-miner --network main --address lt1… --threads 4         # beside it: main's first blocks (step 8)
latarisd --network testnet                                  # a node of the testnet
ltr-miner --network testnet --address tlt1… --threads 4     # beside it: coins for the faucet's address
```
The faucet's address is `wallet.address` in `https://faucet.lataris.com/api/status`; its coins can be spent 100 blocks
after they were mined, and until then the faucet shows as degraded. The pool (`ltr-pool`) does not mine either: it
hands out work and checks the shares miners send from their own machines. It is still the one role a host's mining
clause could be read against: leave it off the first server if in doubt, and add it later on a host that allows it.

**Memory and disk.** Measured in the rehearsal on 2026-12-13 (run 49117316380, `seed-memory.sh`): a network's node at
rest with 30,000 blocks, about 580 MiB; with 200 peers each asking for the whole chain twice, 1,909 MiB on main's
settings and 2,492 MiB with the testnet's chain-serving load; plus, per node, up to 768 MiB of proof-of-work caches
(256 MiB each: the current and next key, and a third for a moment at a key change). The other services' high-water
marks are in every rehearsal's job summary (`contrib/deploy/staging/footprint.sh`, after the smoke test). So 12 GB
holds both nodes flooded at once (about 6.5 GB) and leaves more than 5 GB for the services, the signet node (Bitcoin
Core's defaults: a 450 MiB database cache and a 300 MB mempool) and the system. On 8 GB without the maker, both nodes
at rest take about 2.2 GB with their caches and one flooded node about 3.3 GB, but both flooded at once would leave too
little for the rest: choose 12 GB if the seeds may draw such floods. Disk: both chains start empty, and a block holds
at most 800,000 weight units, so they grow by at most about 1.2 GB a day on main (a block a minute) and 2.3 GB on the
testnet (one every 30 seconds) if every block were full, and by a few MB a day with a new network's nearly empty
blocks; each explorer's index follows its chain. The signet node's chain with its two indexes is a few GB (not measured
here). The signet node's own memory and disk use were not measured in the rehearsal. The rest is small:
Prometheus' 60 days, the journal's 1 GiB, four encrypted backups of each kind.
`DiskAlmostFull` (`ALERT_DISK_PERCENT`) warns before the disk fills.

**What one server gives up.**
- **The seeds alone.** The node that takes every inbound connection is the node the explorer, the wallet service and the
  pool read, so a flood of peers takes memory and CPU from them; and the ADR 0011 measurement refuses a seed that runs
  anything else, so it waits for seed servers of their own.
- **Three regions.** One data centre: its outage, or a network cut there, takes away both networks' only public nodes.
  Nodes already running keep their peers and their chain, but a new node finds nobody until the server is back.
- **No single point of failure.** When the server is down, the website, both explorers and web wallets, the faucet,
  the maker, the pool and the status page are down together, and the status page cannot say so (it runs there): check
  it from elsewhere, for example `curl -fsS https://status.lataris.com/status.json` from your own computer.
- The services' credentials and the faucet's and the maker's keys share a machine with a public P2P listener, and the two
  networks share one kernel (their units, users and directories stay apart). Backups still leave the server ("Backups").

**Growing later.** Add a seed server (seed2, then seed3), each a Debian 12 or 13 server in another region:
1. `site.env`: `MACHINES=seed1+explorer+pool+website+status,seed2` and `MONITOR_SOURCES=` the first server's IPv4 and
   IPv6 addresses (its Prometheus now reads the new server's metrics); `site.testnet.env`:
   `MACHINES=seed1+explorer+faucet+maker+pool,seed2`. Render both.
2. Provision the new server (main, then the testnet, with the metrics password, the same on both servers), check
   `nc -vz <new address> 47333` and `47433`, then change one record: `seed2.lataris.com` A to the new address.
3. Provision the first server again (its nodes now keep `seed2` connected; Prometheus scrapes it), with
   `--metrics-password-file`. Set `ALERT_MIN_PEERS=2` again once all three seeds run (each then has two).

No new release is needed: the DNS seed names stay, and the fixed seed compiled into the release (the first server's
address) keeps working while the server keeps that address. Run `fixed-seeds.sh` again before the next release you make
anyway, so it carries the new seeds too. Moving another role to a server of its own works the same way: its own item in
`MACHINES`, render, provision the new server, provision the first again, then point the role's records at the new server.

### 1. Machines and roles
| Server (default name) | Main runs | The testnet runs beside it | Public ports |
|---|---|---|---|
| seed1, seed2, seed3 | a seed node | a seed node | 47333, 47433 (P2P), 443 (a redirect), 80 |
| explorer | latarisd, `ltr-explorer`, the web wallet's site and wallet service | the same for the testnet, the faucet (+ its wallet service and miner) and the demo maker (+ its signet Bitcoin Core) | 80, 443 |
| pool | latarisd, `ltr-pool` | the same for the testnet | miners 47350 (main), 47450 (testnet), 80, 443 |
| website | the website, the status probe, Prometheus, Alertmanager | nothing: it is main's (the testnet's pages link to it) | 80, 443 |

A starting point (not measured): 2 vCPU, 4 GB, 40 GB SSD for a seed (not burstable); the explorer server (two
nodes, the faucet, the maker, a signet node with indexes) 4 vCPU, 8 GB, 120 GB; the pool 2 vCPU, 4 GB, 40 GB;
the website 1 vCPU, 2 GB, 20 GB. Port 9443 (metrics) is open on every server but the website's, to `MONITOR_SOURCES`
only. Main has **no faucet and no maker**: the render refuses both.

### 2. DNS records (every host, per network)
Create them **before** anything is deployed (each node keeps the seeds connected by name, and latarisd stops until
every name resolves; a 300 s TTL helps). `<web>` is the website's server, `<explorer>` the explorer's, `<pool>` the
pool's, `<seedN>` each seed's.

| Name | Type | Value | Network |
|---|---|---|---|
| `lataris.com` | A, AAAA | `<web>` | main (the website) |
| `www.lataris.com` | CNAME | `lataris.com` | main |
| `status.lataris.com` | CNAME | `lataris.com` | main |
| `explorer.lataris.com` | A, AAAA | `<explorer>` | main |
| `wallet.lataris.com` | A, AAAA | `<explorer>` | main (the browser wallet's main build) |
| `pool.lataris.com` | A, AAAA | `<pool>` | main |
| `seed1.lataris.com`, `seed2.lataris.com`, `seed3.lataris.com` | A | each `<seedN>` (IPv4 only; see below) | both |
| `testnet-explorer.lataris.com` | A, AAAA | `<explorer>` | testnet |
| `testnet-wallet.lataris.com` | A, AAAA | `<explorer>` | testnet (the browser wallet's testnet build) |
| `faucet.lataris.com`, `testnet-faucet.lataris.com` | A, AAAA | `<explorer>` | testnet (both names answer) |
| `testnet-maker.lataris.com` | A, AAAA | `<explorer>` | testnet (the demo maker) |
| `testnet-pool.lataris.com` | A, AAAA | `<pool>` | testnet |
| `lataris.com` | CAA | `0 issue "letsencrypt.org"`, `0 issue "sectigo.com"`, `0 issuewild ";"`, `0 iodef "mailto:<ACME_EMAIL>"` | both |

(The testnet's status page, `testnet-status.lataris.com`, exists only if you give it a server of its own; the
default has none, and main's status page watches main's services and both networks' nodes.) The seeds listen for
P2P on IPv4 only (`p2pbind = "0.0.0.0"`): give a seed an AAAA record only after changing that to `"::"` and checking
that IPv4 peers still connect. Accounts, DNSSEC, CAA and HSTS preload: "Accounts and DNS", below.
Check: `dig +short A seed1.lataris.com explorer.lataris.com testnet-explorer.lataris.com …` returns the right server for each.

### 3. The settings
Two files, one per network (`contrib/deploy/site.env` is main's, `contrib/deploy/site.testnet.env` the testnet's);
`KEY=value` lines, no secrets. `render.sh` refuses a machine whose roles need an empty required value.

| Setting | Where | What |
|---|---|---|
| `ACME_EMAIL` | both, **required** | the certificate authority's contact address |
| `MONITOR_SOURCES` | both, **required** for monitoring | the website server's public IPv4 and IPv6 addresses (the only ones that may read the others' metrics) |
| `POOL_ADDRESS` | both, **required** | the pool's payout address from a wallet you keep (`lt1…` on main, `tlt1…` on the testnet) |
| `BACKUP_AGE_RECIPIENT` | both, **required** for backups | an age public key (`age-keygen` on an offline machine; its private key never goes on a server) |
| `MACHINES` | both | which roles share a server (step 1); the testnet's items are main's servers |
| `TESTNET_ALONGSIDE` | main | `yes`: main's firewall opens the testnet's P2P and pool ports, its Caddy imports the testnet's sites and its Prometheus scrapes its nodes |
| `INSTANCE` | testnet | `testnet` (the default): it runs on main's servers beside main. Empty: servers of its own |
| `MAKER_BITCOIND_URL`, `MAKER_BITCOIND_SHA256` | testnet, **required** for the maker | the Bitcoin Core release the signet node is installed from and its SHA-256, read from that release's `SHA256SUMS` after you checked it against Bitcoin Core's builder signatures (bitcoincore.org/en/download). `provision.sh` refuses a download that does not match |
| `MAKER_ETH_RPC`, `MAKER_SWAPLOCK_ADDRESS`, `MAKER_SWAPLOCK_FROM_BLOCK`, `MAKER_SWAPLOCK_CODE_HASH` | testnet | Sepolia operators (three public ones by default, at least two that must agree), and, once SwapLock is deployed (step 10), its address, block and code hash. Empty address: the Ethereum pairs stay closed |
| `MAKER_RATE_SATS_PER_LTR` | testnet | the demo's fixed rate |
| `OPERATOR_CONTACT`, `ADMIN_SOURCES`, `ALERT_EMAIL_*` | both, optional | a contact shown on the services; SSH only from these addresses; alert mail |
| `DOMAIN`, `*_HOST`, `WALLET_HOST`, `FAUCET_ALIAS_HOST` | both | every host name; the defaults are the DNS table above |
| `EDGE_PROXY_SOURCES`, `EDGE_PROXY_CLIENT_HEADER` | both, optional (the same in both on one server) | an HTTP reverse proxy in front of the web sites: its networks and the header with the visitor's address ("Behind a reverse proxy (optional)") |

Main's file has `NETWORK=main`, no `FAUCET_HOST` and no maker settings; the testnet's has `NETWORK=devnet`. Edit both;
`contrib/deploy/check.sh` renders the shipped files with stand-ins for the required values.

### 4. Fixed seeds, before the release
The release carries each network's fixed seeds: the seed servers' own addresses, compiled into latarisd, which a
fresh node dials when a minute passes without an outbound connection (its DNS lookups failed, were blocked or gave
nothing that answers; `crates/ltr-p2p/src/seeds.rs`). With them, finding the network does not depend on DNS alone.
Fill them **before the release is built**: the servers exist (step 1) and the DNS names point at them (step 2).
```sh
contrib/deploy/fixed-seeds.sh --network main --env contrib/deploy/site.env       # the match arm for Network::Main
contrib/deploy/fixed-seeds.sh --network testnet --env contrib/deploy/site.testnet.env
```
Paste both arms into `fixed_seed_entries` in `crates/ltr-p2p/src/seeds.rs` and commit; the release (step 6) ships them.
Compiled-in addresses cannot move without a release, so give the seeds addresses they keep (a reserved IP), and run
this again, with a new release, if a seed moves. DNSSEC on the domain ("Accounts and DNS") protects the names.
Check: `cargo test -p ltr-p2p seeds` passes (each entry is a public address on the network's P2P port); after step 7, a
fresh node with its DNS seed lookups failing still connects (`lataris-cli --network main getpeerinfo`).

### 5. The launch block: the genesis ceremony (the first step of main's launch)
Steps 0 to 4 are preparation and may take days; from here on, go without pausing. Main's genesis is made now, with a
headline quoting the latest Bitcoin block, so nobody could have mined after it in advance (docs/GENESIS.md):
```sh
scripts/genesis_ceremony.sh --launch now --dry-run    # the headline it would use; changes nothing
scripts/genesis_ceremony.sh --launch now              # reads the latest Bitcoin block from two independent sources,
                                                      # then builds main's genesis and writes it
```
It writes main's genesis into the code (`MAIN_GENESIS_PROVISIONAL` becomes false), SPEC §6.1, the vectors, the
website's facts and `contrib/genesis/main-result.json`, then prints the new hash and the checklist: check, commit,
release build, sign, deploy. Run the checks it names, commit, and push the commit with the release's `v<version>` tag
at once: step 6 builds from that tag. If a source cannot be read, name another with `--btc-source` (docs/GENESIS.md).
Check: `scripts/genesis_ceremony.sh --verify contrib/genesis/main-result.json` passes on a second machine;
`scripts/heavy.sh cargo test -p ltr-consensus genesis` passes.

### 6. The release: build, sign, publish
Docs/RELEASE.md has the details; the order is:
```sh
scripts/release.sh --in-image                  # the server tarball, the web builds (web/wallet is main's browser wallet,
                                               # web/wallet-testnet the testnet's), SHA256SUMS, latest.json (docs/RELEASE.md, "Making one")
# on each of two maintainers' offline machines (docs/RELEASE.md, "Signing"):
ssh-keygen -Y sign -f ~/.ssh/lataris-release -n lataris-release SHA256SUMS && mv SHA256SUMS.sig "SHA256SUMS.$name.sig"
# …the same for SHA256SUMS.macos, SHA256SUMS.android, SHA256SUMS.wallet and SHA256SUMS.wallet-testnet (namespace lataris-release),
# and for latest.json (namespace lataris-update)
scripts/release.sh --verify dist               # two distinct signatures required
scripts/publish_release.sh --create            # a draft on GitHub; read it, then publish it
```
Check: `scripts/release.sh --verify dist` passes; the draft release on GitHub lists the files. Two things go into
**a later release** and so want this step again: SwapLock's address (step 10), and main's minimum chain work (step 8,
"The first release after launch"); run steps 7–8 with the first release, then upgrade with the next
(`provision.sh --release` again; "Upgrades").

### 7. Render, then provision, in this order
On your machine, in a checkout of the commit being released:
```sh
contrib/deploy/render.sh --env contrib/deploy/site.env --out contrib/deploy/out-main
contrib/deploy/render.sh --env contrib/deploy/site.testnet.env --out contrib/deploy/out-testnet
```
Each machine gets `out-main/<machine>/` and `out-testnet/<machine>/`; nothing in them is secret. Copy the
checkout (`contrib/deploy`, `scripts/release.sh`, `scripts/status_probe.py`, `contrib/release-signers`), the
release directory and the metrics password (`openssl rand -hex 24`, the same on every server) to each server and run
there as root, in an SSH session logged in with a key (a second session must check a key login before the first
closes). Order matters: **main on every server first** (it sets the server up: packages, firewall, SSH, Caddy), the
**testnet after it on the same server**.

| Order | Server | Main | Then the testnet |
|---|---|---|---|
| 1 | seed1, seed2, seed3 | `provision.sh --rendered out-main/seedN --release R --metrics-password-file PW` | `provision.sh --rendered out-testnet/seedN --release R` |
| 2 | explorer | `… out-main/explorer …` | `… out-testnet/explorer …` (its faucet words and the maker's: step 9) |
| 3 | pool | `… out-main/pool …` | `… out-testnet/pool …` |
| 4 | website | `… out-main/website …` (status last: it scrapes the others) | nothing |

`R` is the same release directory for both. Shred the password file when the server is done. A step that fails is run
again after the fix: `provision.sh` brings a server to the rendered state, and never overwrites words not yet taken
offline. What `provision.sh` does, in order, is under "Deploying, in order".
Check, per server: `systemctl status lataris-node caddy sshguard` (`lataris-testnet-node` beside it for the
testnet); `lataris-cli --network main getblockcount` answers `0` and `getblockhash 0` is the hash in
`contrib/genesis/main-result.json`, the ceremony's (`--network devnet` for the testnet, its own genesis);
`nc -vz seed1.lataris.com 47333` and `47433` connect; `curl -sI https://explorer.lataris.com` and
`https://testnet-explorer.lataris.com` answer with HSTS; `https://wallet.lataris.com/` and
`https://testnet-wallet.lataris.com/` load. With `contrib/deploy/check.sh` passing before you started (static
checks of everything rendered), and the staging rehearsals below passing, a failure here is the servers' or the DNS's.

### 8. First blocks on main (mining from genesis)
Main's genesis is the ceremony's (step 5); no node accepts a main block more than two hours before its time (block 1
must come after the genesis time and at most two hours ahead of a node's clock), and the first
4,320 blocks pay no subsidy, so the first hours are for the stale-rate and the network, not for coins. Mine from a
machine that holds main's wallet address (create it with the desktop app or `ltr-wallet-cli`), against a main node
(a seed's own is fine, over SSH, or any synced main node):
```sh
ltr-miner --network main --address lt1… --threads 4          # solo: blocks pay lt1…
ltr-miner --network main --pool pool.lataris.com:47350 --user lt1… --worker rig1   # or through the pool
```
`ltr-miner` runs the fast mode when it has 2.1 GB to spare (`--mode light` otherwise, slower). A new block at least every
few minutes at first, then one a minute. Until the first block the status page's "no new block" alert fires: that is
correct. Check: `lataris-cli --network main getblockcount` rises on every seed and on the explorer's node;
`https://explorer.lataris.com/api/health` says `"ok": true` with the same height; the pool's `https://pool.lataris.com/stats`
counts shares; the status page lists every service up.

**The first release after launch** raises main's `minimum_chain_work` (`crates/ltr-consensus/src/params.rs`,
[P2P-19]; 0 at launch, when the chain has no work) to the `chainwork` of a block a day or more below the tip
(`lataris-cli --network main getblockheader <hash>`, the same on two nodes you run), and its test with it. Until then
a fresh node can be fed a low-work chain above its own tip (docs/KNOWN_ISSUES.md). docs/LAUNCH.md lists it in the
launch checklist.

### 9. The testnet's faucet and the demo swap maker
`provision.sh` on the explorer server created two wallets and left two files only root can read: the faucet's 24 words
(`/root/lataris-testnet-faucet-recovery.json`) and the demo maker's inventory words
(`/root/lataris-testnet-maker-recovery.json`; they derive its Bitcoin and its Ethereum keys). Take each **offline**
and shred the file, in an interactive session (`ssh -t`):
```sh
lataris-testnet-take-faucet-words                                          # the faucet's words, once; type SHRED
lataris-testnet-take-faucet-words /root/lataris-testnet-maker-recovery.json  # the maker's
```
(On servers of their own, without `-testnet`.) The demo maker also needs coins: Bitcoin signet coins at the maker's
signet wallet (`bitcoin-cli -conf=/etc/lataris-testnet/bitcoin.conf -datadir=/var/lib/lataris-testnet-bitcoind getnewaddress`,
from a signet faucet) and testnet LTR at its first receive address (the faucet, or mining to it); for the Ethereum pairs
(after step 10) Sepolia ETH and Circle's Sepolia USDC at the address `ltr-maker eth-address` printed during provisioning.
It quotes only once both its nodes are synced (the signet node needs hours the first time).
**The maker list.** Provisioning also wrote `/root/lataris-testnet-maker-entry.json`: the maker's entry
(name, URL, identity key hash, pairs). Copy it into `contrib/makers/devnet.json` (`"makers": [ … ]`), commit, and
release again (step 6): the wallets read the list built into the release. docs/MAKER.md, "The maker list", has the
signing step for the signed copy.
Check: `curl -s https://testnet-maker.lataris.com/v1/info` names the maker and its pairs; `curl -s -H 'Content-Type: application/json' --data '{"direction":"sell_ltr_for_btc","amount_c1":100000000}' https://testnet-maker.lataris.com/v1/quote` returns signed terms;
`https://faucet.lataris.com/` pays a claim.

### 10. SwapLock (the Ethereum side of the swaps)
Deploying costs a little Sepolia ETH for gas and needs Foundry; the key is given to `forge`, never written anywhere
(`contracts/evm/README.md`, "Deploying"):
```sh
cd contracts/evm
forge script script/DeploySwapLock.s.sol --rpc-url <a Sepolia JSON-RPC URL> --account <keystore name> --broadcast
```
It prints `chain_id`, `contract`, `code_hash` and `from_block`. Check the code on two independent operators
(`cast code <contract> --rpc-url <url> | cast keccak` equals `code_hash` on both). Then:
1. `crates/ltr-swap/src/eth/release.rs`: in `pin(EvmNetwork::Sepolia)` set `deployed: Some((address, from_block))`
   (the wallets show the Ethereum pairs only once the release pins an address; `SEPOLIA_CODE_HASH` is the script's default caps'
   hash, which `contracts/evm/test/DeploySwapLock.t.sol` checks: other caps need that changed too).
2. `contrib/deploy/site.testnet.env`: `MAKER_SWAPLOCK_ADDRESS`, `MAKER_SWAPLOCK_FROM_BLOCK` (and `MAKER_SWAPLOCK_CODE_HASH`,
   which `check.sh` holds equal to `release.rs`'s).
3. Build, sign and publish the release (step 6), render the testnet again and provision the explorer server again
   (`out-testnet/explorer`, the new release): the maker now trades ETH and USDC.
Check: `curl -s https://testnet-maker.lataris.com/v1/evm/info` lists the Ethereum pairs; the desktop wallet shows them.
Main's SwapLock is a separate deployment with caps you choose (no defaults); it has no pin yet, and no kit setting
(there is no demo maker on main).

### 11. After every change
`contrib/deploy/check.sh` (static checks of everything the kit renders, with Docker), then the rehearsals ("Staging"):
`contrib/deploy/staging/staging.sh up` and `scripts/staging_smoke.sh` for the testnet's code paths on regtest, and
`staging.sh --main up` and `scripts/staging_smoke.sh --network main` for main's real parameters. The lists of "Checks
after each step" above are the live ones; "Monitoring and alerts" says what Prometheus watches.

### Both networks, other layouts
- **Servers of their own for the testnet** (not main's): set `INSTANCE=` (empty) in `site.testnet.env`, list the
  roles you want on them, and leave the seeds out (their names are main's); the testnet's nodes find the seeds by
  name. Such a server has its own firewall, Caddy and, with the status role, status page
  (`testnet-status.lataris.com`). Native or the Docker variant.
- **One network only**: render only that file. The Docker variant (below) is one network per server.
- **Main alone before the testnet**: `TESTNET_ALONGSIDE=no` in `site.env` (the default); set it to `yes` and
  provision main again when the testnet joins.

### Behind a reverse proxy (optional)
The web sites may sit behind an HTTP reverse proxy (a filtering CDN): its addresses in the sites' DNS records, the
server behind it. Native only: `render.sh` refuses the settings with `--target docker`.

**Which names.** Behind the proxy: the HTTP-only names, that is the website and `www`, `status`, both explorers, both
web wallets, `faucet` and `testnet-faucet`, and `testnet-maker`. Not behind it: the three seed names, which carry the
P2P ports (47333, 47433) and are compiled into the release, and `pool` and `testnet-pool`, which carry the miners'
TCP ports (47350, 47450). Their records keep the server's own address, so that address stays public: the proxy
protects the web sites, not the server. What reaches the server directly still meets its firewall and Caddy as before.

**The settings.** In both files (on one server main's Caddy and firewall serve both networks' sites, and the
testnet's file renders its own sites' part; `render.sh` refuses two files beside each other that disagree):
```sh
EDGE_PROXY_SOURCES=<the proxy's IPv4 and IPv6 networks, as its operator publishes them, comma-separated>
EDGE_PROXY_CLIENT_HEADER=<the header in which it states the visitor's address; empty: X-Forwarded-For>
```
Render both, then provision main and then the testnet (step 7). With them set:
- **Caddy** trusts those networks, and no other address, for the visitor's address (`servers { trusted_proxies static
  …; client_ip_headers …; trusted_proxies_strict }`: the header is read from the right, the last address not of the
  proxy's networks). Every site that passes requests to a service that counts visitors (the explorer, the wallet
  service, the faucet, the maker) hands it one `X-Forwarded-For`, that address, whatever the request carried; from
  any other source it is the connection's own address, so a visitor who connects to the server directly cannot state
  another. The services still believe the header from Caddy (loopback) only. Caddy writes no access log.
- **The firewall** accepts new connections to 80 and 443 (TCP, and UDP 443) from those networks without the
  per-source limit, which would otherwise throttle the proxy's few addresses. Every other source, and every other
  port, keeps its limits.

Use a header the proxy sets itself and never passes on from a visitor. The networks are trusted, not your account
with the proxy: whatever the proxy lets anyone send to your server arrives from them. When the proxy publishes a new
list, change the setting and provision again; until then its new addresses are limited per source and their visitors
are counted as the proxy.

**At the proxy:**
- **Nothing rewrites pages or scripts**: no minifying, injected scripts or analytics, rewritten links or e-mail
  addresses, or images changed in place. The browser wallet checks its own files against the release's signed hashes
  and allows no script but its own; a rewritten file is refused.
- **No browser challenges or bot checks** on the explorers, the wallets, the faucet, the maker and `status`: the
  wallets, the miners and the status probe (it runs on the server and fetches the public names, as
  `lataris-status-probe`) are not browsers, and the website's pages read `status.json` and `/api/stats` in the
  background, where no challenge can be answered.
- **HTTPS to the server, with its certificate verified** (Caddy's certificates are real ones for every name).
- **Certificates keep renewing through the proxy.** Caddy obtains and renews its certificates itself, with ACME
  HTTP-01 or TLS-ALPN-01 (its defaults; the kit sets no other). TLS-ALPN-01 cannot pass a proxy that ends TLS, so
  renewals use HTTP-01: the certificate authority's requests for `/.well-known/acme-challenge/…` must reach Caddy,
  neither answered, cached nor challenged by the proxy. Caddy answers them on port 80 and on 443 alike, and Let's
  Encrypt (Caddy's first choice) follows a redirect from HTTP to HTTPS, so a proxy that redirects HTTP to HTTPS
  itself is fine as long as it passes the HTTPS request on. Turn the proxy on after Caddy has its first certificates
  (DNS straight to the server at the first provisioning), and watch the first renewal (`journalctl -u caddy | grep -i
  certificate`).
- **The CAA records** (step 2) allow only the kit's certificate authorities: add the ones that issue the proxy's own
  certificates for your names, or it cannot get them.
- **Caching follows the server's headers** (`Cache-Control`: `/assets/` immutable, pages and release files
  `no-cache`, the APIs `no-store`), with no rule that caches everything; purge the proxy's cache at each release.
- **The explorer's live events pass through uncached and unbuffered**: `/api/events` is a server-sent event stream
  with a keep-alive every 15 seconds, so the proxy's idle timeout must be longer than that. Over HTTP/1.1 between
  the proxy and the server, Caddy ends a stream after 60 seconds and the page reopens it ("Rate limits").
- **Request bodies of up to 820 KB** on the web wallets' broadcast path (one transaction); the others take 64 KB at
  most.

HTTP/3 needs nothing: visitors' QUIC ends at the proxy, and UDP 443 on the server stays open, limited per source,
for anyone who connects directly.

## What the operator provides
Nothing below can be done from the repository; each item blocks the step named.

| Item | What for | Blocks |
|---|---|---|
| **Servers**: seven Debian 12 or 13 machines by default (below; one server is enough to start: "One server to start"), with SSH as root (or a sudo user) **by key** | running the roles | everything |
| **Three regions for the seeds** (for example Europe, North America, East Asia) | the seeds, and the ADR 0011 measurement | the measurement |
| **The domain and its DNS** (records below; the accounts secured as in "Accounts and DNS") | names, certificates, the DNS seeds compiled into latarisd | everything |
| `ACME_EMAIL` in site.env | the certificate authority's contact | rendering |
| `MONITOR_SOURCES` in site.env: the status machine's public IPv4 and IPv6 addresses | Prometheus reading the other machines' metrics | monitoring |
| A **metrics password**: one random string (for example `openssl rand -hex 24`), kept in the operator's password manager | Caddy's metrics sites and Prometheus | monitoring |
| `POOL_ADDRESS`: an address (`tlt1…`) of a testnet wallet the operator keeps | the pool's blocks pay it; miners are paid from it | the pool |
| `BACKUP_AGE_RECIPIENT`: an age public key; its private key stays offline (`age-keygen -o key.txt` on an offline machine) | encrypted backups | backups |
| **Release keys** in `contrib/release-signers` and a release signed by two of them (docs/RELEASE.md) | `provision.sh` installs only a release that `scripts/release.sh --verify` accepts | the native variant (the Docker variant builds from the checkout instead) |
| A mailbox for `security@` the domain (named in `/.well-known/security.txt`) | vulnerability reports | nothing, but expected |
| Optional: `ADMIN_SOURCES`, `OPERATOR_CONTACT`, `ALERT_EMAIL_*` and an SMTP password | SSH from known addresses only; a contact on the faucet and explorer; alert mail | nothing |

### The machines
`MACHINES` in the settings file says which roles share a machine. The default for a network of its own (the runbook, step 1, has the two networks together):

| Machine | Roles | Public ports | A starting point (not measured) |
|---|---|---|---|
| seed1, seed2, seed3 | one seed each (a node of main, 47333, and of the testnet, 47433) | P2P 47333 and 47433, HTTPS 443 (a redirect), 80 | 2 vCPU, 4 GB, 40 GB SSD; not burstable (ADR 0011) |
| explorer | latarisd + ltr-explorer, which also serves the web wallet's site and the wallet service | 80, 443 | 2 vCPU, 4 GB, 40 GB |
| faucet (testnet only) | latarisd + ltr-walletd + ltr-faucet + a miner paying the faucet; with the role `maker`, the demo swap maker and its signet Bitcoin Core | 80, 443 | 2 vCPU, 4 GB, 40 GB (8 GB and 120 GB with the maker) |
| pool | latarisd + ltr-pool | miners 47350 (main), 47450 (testnet), 80, 443 | 2 vCPU, 4 GB, 40 GB |
| website | the website, the status probe, Prometheus, Alertmanager | 80, 443 | 1 vCPU, 2 GB, 20 GB |

Port 9443 (metrics) is open on every machine but the status one, to `MONITOR_SOURCES` only. SSH (`SSH_PORT`)
is open everywhere, rate-limited per source, or only to `ADMIN_SOURCES` when that is set ("SSH"). Each item
of `MACHINES` is one machine; to save machines, join roles with `+` (for example `explorer+faucet`). Keep the
seeds alone: the ADR 0011 measurement refuses a seed that runs anything else.

## Accounts and DNS
Whoever controls the domain's DNS can point every name, the DNS seeds compiled into latarisd included, at
their own servers, and get certificates for them. Secure the accounts before the first record:
- **Two-factor authentication** on every account that can change the domain or the machines: the registrar,
  the DNS host (if separate), the hosting provider(s), and the mailbox that receives their password resets
  and the certificate authority's mail (`ACME_EMAIL`). Prefer security keys (WebAuthn) to codes; keep the
  recovery codes offline. Give each person their own login; remove a login when its person leaves.
- **Registrar lock**: turn on the transfer lock (status `clientTransferProhibited`), and the registry lock
  where the registrar offers one, so the domain cannot be moved or its name servers changed without a
  manual, out-of-band confirmation.
- **DNSSEC**: sign the zone at the DNS host and publish its DS record at the registrar; check it
  (`dig +dnssec lataris.com SOA` shows an `ad` flag through a validating resolver, or use a DNSSEC
  analyser). Before changing DNS host, follow both hosts' key-rollover procedure, or resolution fails.
- **CAA**: only the certificate authorities Caddy uses may issue for the domain (record below);
  `issuewild ";"` forbids wildcard certificates, which nothing here uses; `iodef` names where a CA reports a
  refused request.
- **HSTS preload**: Caddy sends `Strict-Transport-Security: max-age=63072000; includeSubDomains; preload` on
  every site. Once every name under the domain answers over HTTPS (all of the records below do), the domain
  can be submitted at https://hstspreload.org. Browsers then never use plain HTTP for any name under it;
  leaving the list takes months, so submit only when that is meant to last.
- **security.txt**: `https://lataris.com/.well-known/security.txt` (from
  `apps/website/public/.well-known/security.txt`) names where vulnerabilities are reported and has an
  `Expires` date at most a year ahead. Renew it every year in a release; `check.sh` fails once it has passed.

## DNS records
The runbook's step 2 lists every host of both networks. The rules behind it: create every record **before**
deploying anything (each node keeps the seeds connected by name, `addnode` in its `lataris.toml`, and latarisd stops
at start when such a name does not resolve; systemd then restarts it every 5 seconds until it does); a short TTL
(300 s) helps while deploying. The three seed names are the DNS seeds compiled into latarisd for main and the
testnet (`crates/ltr-p2p/src/seeds.rs`): every node of either network looks them up when it knows few peers and
dials its own network's port (main 47333, testnet 47433), so each must point at a seed that is up, or at
nothing. `contrib/deploy/fixed-seeds.sh --network main` (or `testnet`) prints the fixed seeds from them, which go
into the release before it is built (the runbook, step 4), so a fresh node does not depend on DNS alone. The web wallet's name is `WALLET_HOST` (left out: `wallet.<DOMAIN>` on main, `testnet-wallet.<DOMAIN>` on the
testnet): Caddy serves the wallet's page and, on the same origin, the wallet service (`/api/wallet/v1/…`) and the
region hint (`/api/region`) from the explorer machine.

A seed listens for P2P on IPv4 only (`p2pbind = "0.0.0.0"` in its rendered `lataris.toml`); give its name an
AAAA record only after changing that to `"::"` and checking that IPv4 peers still connect.

## Rendering
On the operator's machine, in a checkout of the repository at the commit being deployed:
```sh
$EDITOR contrib/deploy/site.env                 # main's REQUIRED lines, and the OPTIONAL ones wanted
$EDITOR contrib/deploy/site.testnet.env         # the testnet's
contrib/deploy/render.sh --env contrib/deploy/site.env --out contrib/deploy/out-main       # every machine, native; or name machines
contrib/deploy/render.sh --env contrib/deploy/site.testnet.env --out contrib/deploy/out-testnet
contrib/deploy/check.sh                         # optional: checks what the kit renders, with Docker
```
`render.sh` refuses empty required values that a machine needs, a host name that is not one, an address
list item that is not an address, a faucet or a maker on main, the testnet on main's machines with the Docker variant, a role on two machines, and any key the settings do not
document (each key is exported to the programs it runs, so a stray `PATH` or `LD_PRELOAD` never is). Each machine gets
`contrib/deploy/out/<machine>/` (or under `--out`; ignored by git): `etc/caddy/Caddyfile`, `etc/nftables.conf`, `etc/lataris/…`
(latarisd's settings, the explorer's, faucet's and pool's environment files, the probe's targets),
`etc/prometheus/…` on the status machine, plus `roles` and `machine.env`, which `provision.sh` reads. Nothing
in it is secret. Change site.env or a template, render again and provision again: the rendered files say so
at the top, and edits made on a server are overwritten.

## Deploying, in order
For each machine: copy the checkout (or at least `contrib/deploy`, `scripts/release.sh`,
`scripts/status_probe.py` and `contrib/release-signers`), its rendered directory, the release (the server
tarball, `SHA256SUMS` and its signatures, and for the website machine `latest.json` with its
`latest.json.<name>.sig` files) and the metrics password to the server, then run as root, in an
SSH session logged in **with a key**:
```sh
contrib/deploy/provision.sh --rendered out/<machine> --release ~/release-<version> \
  --metrics-password-file ~/metrics.password
shred -u ~/metrics.password
```
`provision.sh` (Debian 12 or 13, as root; `--help` lists its options) does, in this order:
1. checks, before changing anything: Debian 12 or 13, the rendered files, that the firewall opens the port sshd
   listens on, and that root or the user who ran sudo has a public key sshd accepts ("SSH");
2. packages: nftables, chrony, unattended-upgrades, sshguard, age, zstd, Prometheus' node exporter, Caddy
   from Caddy's own apt repository, and Prometheus and Alertmanager on the status machine. Caddy's signing
   key must hold exactly the fingerprints `provision.sh` carries (the primary key and each subkey of
   https://dl.cloudsmith.io/public/caddy/stable/gpg.key); the keyring an earlier run installed is checked
   again on every run, and nothing (not `--yes`) skips the check. When Caddy publishes a new key, compare it
   with https://caddyserver.com/docs/install#debian-ubuntu-raspbian and give its full set with
   `--caddy-key-fingerprint FPR,FPR,…`. `/etc/apt/preferences.d/caddy-stable.pref` lets that repository
   supply the `caddy` package and nothing else;
3. with `ADMIN_SOURCES` set: the check that this SSH session's address is in it;
4. the firewall (`/etc/nftables.conf`, checked with `nft -c` first), before any service is installed;
5. SSH with keys only (an sshd drop-in, checked with `sshd -t`, applied with a reload that keeps open
   sessions) and sshguard ("SSH");
6. automatic security updates (Debian security and Caddy; no automatic reboot), journald limits (1 GiB,
   four weeks), time sync (chrony);
7. the system users (`lataris`, `lataris-explorer`, `lataris-faucet`, `lataris-pool`, `lataris-status`, and on the testnet `lataris-maker` and `lataris-bitcoind`; with `INSTANCE=testnet` each carries `-testnet`: `lataris-testnet-faucet`…);
8. the release: `scripts/release.sh --verify` (at least two distinct signatures from
   `contrib/release-signers`), then unpacked under `/opt/lataris/<release>`, `/opt/lataris/current` pointing
   at it, links in `/usr/local/bin`, the web builds linked from `/usr/local/share/lataris` and
   `/srv/lataris`;
9. the configuration, and the secrets it draws once and never prints ("Secrets"): the node administrator's
   RPC password, each service's own RPC user, the faucet wallet's password, the metrics password's bcrypt
   hash for Caddy;
10. the units, started; on the faucet machine the faucet's wallet is created on the first run, its 24 words
    written to `/root/lataris-faucet-recovery.json` (root-only). The run ends with an instruction to take
    them offline and shred the file, repeated on every run while the file is there ("Backups"). That file is
    never overwritten: if the wallet service has no wallet loaded while the file holds words, the run stops
    and leaves it as it is (the words may be the only copy).

The testnet on main's servers (`INSTANCE=testnet`) is provisioned **after** main on the same server and does
only what is its own: its users, release links, configuration, units, Caddy sites (a file in `/etc/caddy/conf.d`,
which main's Caddyfile imports; Caddy is reloaded, not restarted) and, with the maker role, the signet Bitcoin
Core (a release the operator pins by SHA-256: nothing of a download that does not match is unpacked) and the
maker's seed. It leaves the packages, firewall, SSH, journald, time sync, node exporter and Prometheus as main
made them, and stops if main's firewall does not open its ports (`TESTNET_ALONGSIDE=yes`). Units, users and
directories of the instance are named `lataris-testnet-…`, `/etc/lataris-testnet`, `/var/lib/lataris-testnet…`;
the examples below use the plain names (main, or a testnet of its own) and the testnet's `--network devnet` and
ports: for main say `--network main` and 47333.

Before closing the session, open a second one to check that a key login works. Running `provision.sh`
again is safe and brings the machine to the rendered state. `--skip-release` applies configuration only.
The release tarball's layout it expects: `<name>/bin/` (the programs) and `<name>/web/{explorer,faucet,website}`;
it also accepts `explorer-web`, `faucet-web`, `website` or `site` at the top.

### 1. The seeds (seed1, seed2, seed3)
```sh
systemctl status lataris-node caddy sshguard               # active (running)
. /etc/lataris/node-rpc.env
lataris-cli --network devnet --rpcuser "$LTR_RPCUSER" --rpcpassword "$LTR_RPCPASSWORD" getnetworkinfo   # connections
lataris-cli --network devnet --rpcuser "$LTR_RPCUSER" --rpcpassword "$LTR_RPCPASSWORD" getpeerinfo      # the other seeds
```
A seed takes up to 200 connections in all (`maxconnections = 200` in its rendered `lataris.toml`; latarisd's
default is 125), with `LimitNOFILE=65536` (the Docker variant's `ulimits`), and keeps compact block filters
(`blockfilterindex = true`). The machines that hold a service's credentials (explorer, faucet, pool) run a
node that does not listen at all (`nolisten = true`) and keeps filters too. More capacity than three seeds
give comes from relays that anyone runs ("Run a listening node", below) and from the desktop app's opt-in
"accept incoming connections", not from a larger number here until the seed's memory at that number is
measured: `contrib/deploy/staging/seed-memory.sh` does it under a 4 GB limit ("Staging"). The measured figure
(2026-12-11, release image, 30,000 blocks): 60 MiB resident before; with 190 peers connected, each asking for the
whole chain twice and never reading (so the node queues up to 8 MiB for each), a highest resident size of
**1,872 MiB**, nothing killed, under the 4 GB cgroup limit. The seed accepted 190 of 200: `maxconnections`
counts the node's own 10 outbound connections too. A seed has headroom for more, but not twice as many:
raise the limit only after running the test again with the new number.
From another machine: `nc -vz seed1.lataris.com 47433` connects, and `curl -sI https://seed1.lataris.com`
answers `302` to the website's testnet page (a valid certificate, which the metrics site uses too). Once
all three run, each lists the other two among its peers.

### 2. The explorer and the web wallet's site
```sh
curl -s https://explorer.lataris.com/api/health          # "ok": true once synced
curl -sI https://explorer.lataris.com/ | grep -i -e strict-transport -e content-security   # HSTS from Caddy, CSP from the explorer
curl -sN https://explorer.lataris.com/api/events         # ": keep-alive" every 15 s, "event: block" on a new block
```
```sh
curl -s https://testnet-wallet.lataris.com/api/wallet/v1/tip     # network, genesis, height, "caught_up": true
curl -s https://testnet-wallet.lataris.com/api/wallet/v1/fees    # floor, fast, normal, slow
curl -s https://testnet-wallet.lataris.com/api/region            # {"language": null} from a private address; a code elsewhere
curl -sI https://testnet-wallet.lataris.com/ | grep -i -e content-security -e permissions-policy   # camera=(self): this site only
curl -sI https://explorer.lataris.com/ | grep -i permissions-policy                       # camera=()
systemctl list-timers lataris-region-refresh.timer       # the country file, monthly
```
`testnet-wallet.lataris.com` is `apps/wallet-web` built with the browser backend for the testnet
(`VITE_WALLET_BACKEND=browser`, its `dist-browser/`), which the release carries as `web/wallet-testnet`; the main
network's build is `web/wallet` (`wallet.lataris.com`). `provision.sh` links the build of the network it deploys
as `/srv/lataris/wallet`, and installs the signatures of that build's sums (`SHA256SUMS.wallet-testnet.<name>.sig`).
It is a static site with a page policy of its own (`templates/caddy/sites/wallet.caddy`: scripts from itself
and wasm only, Trusted Types, no framing, the camera allowed for this origin alone, to scan a QR code), and
the explorer's wallet service on the same origin, so there is no CORS. **Nothing on this site is logged**:
Caddy has no access log, and the explorer logs no key, txid or address on `/api/wallet/` or `/api/region`.
The wallet service (docs/EXPLORER.md, "The wallet service") sees the addresses a web wallet asks about,
and never its words or password; the FAQ says so.
`/release/*` on that site holds what the page's service worker checks a new build against
(`current.json`, `SHA256SUMS`, `SHA256SUMS.<name>.sig`; docs/RELEASE.md, "The browser wallet"): served with
`Cache-Control: no-cache`, a missing file is a 404. The release carries the first two inside `web/wallet`;
`provision.sh` adds the maintainers' signatures from the release directory (`SHA256SUMS.wallet.<name>.sig`).

The explorer broadcasts for web wallets with a credential of its own, the RPC user `explorer-wallet`
(role `wallet`: `read` and `sendrawtransaction`, nothing else), loaded by its unit beside the `read` one it
reads the chain with; only `src/broadcast.rs` uses it. Its limits per visitor (an address, an IPv6 /64):
5 requests a second in bursts of 40, 20,000 keys per 10 minutes, 8 MiB of transaction data a minute, one
broadcast every 10 seconds in bursts of 3; four reads of blocks from the node at once for everyone.

The language hint reads a local DB-IP Lite country file, `/var/lib/lataris-region/country.mmdb`, which
`lataris-region-refresh.timer` replaces monthly (and `provision.sh` fetches once at the start; the explorer
starts without it and picks it up within a minute). The file is licensed CC BY 4.0: the credit "IP
Geolocation by DB-IP" (https://db-ip.com) is on the explorer's API page and in the FAQ's list of what the
services keep about visitors. The visitor's address is looked up and dropped: not logged, not kept.

The explorer runs as its own user, `lataris-explorer`, with its index in `/var/lib/lataris-explorer`: it
cannot read the node's data, settings or any other credential, and its RPC user has the role `read`. It
counts its API rate limit per visitor (20 requests a second, bursts of 100): Caddy replaces any
`X-Forwarded-For` a client sends with the client's address (behind a reverse proxy, the address Caddy
resolved: "Behind a reverse proxy (optional)"), and the explorer believes that header from
Caddy only (`explorer.env`: `LTR_EXPLORER_REAL_IP_HEADER`, `LTR_EXPLORER_TRUSTED_PROXIES`). The website's
pages may read `/api/stats` and `/api/region` (`LTR_EXPLORER_CORS_ORIGIN`). docs/EXPLORER.md has the rest.

### 3. The faucet
```sh
systemctl status lataris-walletd lataris-faucet lataris-miner
ls -l /root/lataris-faucet-recovery.json                 # the 24 words, first run only: take them offline now
curl -s https://faucet.lataris.com/api/status            # network, limits, the wallet's balance
```
The miner (`lataris-miner.service`, `MINER_THREADS` threads at the lowest priority) pays the faucet's
wallet, so the testnet has blocks and the faucet has coins from the first day. Coinbase coins are spendable
after 100 blocks; until then `/api/status` shows a zero balance and the status page shows the faucet
degraded ("holds less than one payout"). On a new chain the first blocks take longer, until the difficulty
adjustment (ASERT, half-life 30 minutes) brings it down to the miners there are. Then claim once by hand on
https://faucet.lataris.com/ and see the transaction confirmed on the explorer. To fund the faucet otherwise,
mine to its address or send it coins (`/api/status` shows an address); the `FaucetBalanceLow` alert says when.

### 4–5. The website and the status page (one machine by default)
```sh
curl -sI https://lataris.com/ | grep -i -e content-security-policy -e strict-transport   # connect-src names status. and explorer.; HSTS with preload
curl -sI https://www.lataris.com/why                                # 301 to https://lataris.com/why
curl -s -D - https://lataris.com/.well-known/security.txt           # 200, text/plain, Contact and Expires
curl -sI https://lataris.com/latest.json                             # 200, application/json, Cache-Control: no-cache
curl -sI https://lataris.com/latest.json.<name>.sig                  # 200, text/plain, no-cache (one per signing maintainer)
curl -s https://status.lataris.com/status.json                       # "overall": "up" once everything is
curl -sI -H 'Origin: https://lataris.com' https://status.lataris.com/status.json | grep -i access-control   # the website's origin
systemctl list-timers lataris-status-probe.timer                     # every minute
```
The operator's incident notes for the status page ("Incident notes and the heartbeat", below) are served
from the same place as `status.json`: `curl -s https://status.lataris.com/incidents.json`.
The website's documentation links go to the public repository (`VITE_LTR_SOURCE_BASE`, set when the
website is built: docs/RELEASE.md). The status page (https://lataris.com/status) reads `status.json` and
shows each service as working, degraded or down, or that no current data is available.

Monitoring, on the same machine: `ssh -L 9090:127.0.0.1:9090 -L 9093:127.0.0.1:9093 root@lataris.com`, then
http://127.0.0.1:9090/targets (every target up) and http://127.0.0.1:9090/alerts.

### 6. The pool
```sh
curl -s https://pool.lataris.com/stats                   # "job" set once the node gave a template
ltr-miner --network devnet --pool testnet-pool.lataris.com:47450 --user <your tlt1 address> --shares 3   # from anywhere
```
**The pool protocol has no TLS and no passwords (docs/POOL.md §10).** Anyone can submit shares for any
address (they still do the work), and someone on the path can read or change jobs; a changed job shows as
rejected shares. Tell miners: use a tunnel over untrusted networks; the pool's operator holds the coins and
pays the ledger by hand (`ltr-pool --balances --ledger /var/lib/lataris-pool/ledger.jsonl`, docs/POOL.md
§8). https://pool.lataris.com/ is the pool's own read-only dashboard; its metrics reach Prometheus only.
The pool's RPC user has the role `mining`. **Automatic payouts are off**: the pool's own wallet service, a
threshold, caps, a dry run and a kill switch are in docs/POOL.md §8.4; the kit does not enable them, because the
pool's wallet would then live on the pool's machine. They never run in the pool miners reach: `ltr-pool`
refuses `--auto-payout` and the wallet's options there. `provision.sh` installs, without enabling,
`lataris-pool-payouts.service`: `ltr-pool --payouts-only`, which listens on nothing and reaches loopback only,
runs as `lataris-pool-payouts` (in the group `lataris-pool`, to read the ledger, which the pool now writes
group-readable: on a machine provisioned before, `chmod g+r /var/lib/lataris-pool/ledger.jsonl` once), and alone
loads the wallet's login from `/etc/lataris/pool-wallet/cookie` and `password` (root, 0600). Code run in the
pool therefore cannot pay past the caps. To use it: the pool's `ltr-walletd` on this machine's loopback, those
two files, `systemctl edit lataris-pool-payouts` to `--auto-payout=dry-run` first, then `systemctl enable --now
lataris-pool-payouts`; the kill file is `/var/lib/lataris-pool-payouts/payouts.stop`.

## SSH
- **Keys only.** `provision.sh` installs `ssh/10-lataris.conf` as `/etc/ssh/sshd_config.d/10-lataris.conf`:
  `PasswordAuthentication no`, `KbdInteractiveAuthentication no`, `PermitRootLogin prohibit-password`,
  `MaxAuthTries 3`, `LoginGraceTime 30`, `X11Forwarding no`, `AllowAgentForwarding no`. sshd keeps the
  first value it reads and includes `sshd_config.d/*.conf` first, so these win over the main file and over a
  provider's later drop-in (`50-cloud-init.conf`); `provision.sh` checks the result with `sshd -T`, for root
  and for the user who ran sudo (a `Match User` block in an earlier file can turn passwords back on for one
  user alone), and stops, leaving the drop-in as it was, if any value differs (a file sorting before `10-`
  would win: rename it).
- **The authorized-key guard.** Before anything changes, `ssh-guard.sh keys` looks for a key sshd would
  accept for root and for the user who ran sudo: in the files sshd reads for that user (`AuthorizedKeysFile`
  from `sshd -T`), holding a key `ssh-keygen -l` reads, and passing sshd's `StrictModes` (the file and its
  directories up to the home owned by the user or root, none writable by group or others). Without one,
  `provision.sh` stops and says so: turning password logins off would lock everyone out.
- **No restart.** The drop-in is checked with `sshd -t` and applied with `systemctl reload ssh`, which keeps
  every open session, this one included.
- **sshguard** reads sshd's failed logins from the journal and blocks their source for a while, longer each
  time, in its own nftables tables (Debian's default backend; the kit's firewall file replaces only its own
  table). IPv6 sources are blocked per /64. `/etc/sshguard/lataris.whitelist` (loopback and `ADMIN_SOURCES`)
  is never blocked. To lift a block: `systemctl restart sshguard`.
- **`ADMIN_SOURCES`** (site.env, optional): IPv4 and IPv6 addresses or networks; when set, the firewall
  accepts SSH from them only. `provision.sh` stops if this SSH session's own address is not in the list
  (after the firewall, the next login from it would be refused), and asks before applying it from a session
  that is not over SSH (`--yes` skips the question). Keep a way in that does not depend on one address: a
  provider's web console, or a second address in the list.

## Secrets
Each secret is drawn on the server, once, kept root-only and never printed (but the faucet's words).

| Secret | Where | Who reads it |
|---|---|---|
| The node administrator's RPC user and password | `/etc/lataris/node-rpc.env` (root, 0600) | the node, through systemd; the operator's `lataris-cli` as root |
| Each service's own RPC user: `explorer` (role `read`), `explorer-wallet` (`wallet`, the wallet service's broadcast), `walletd` (`wallet`), `miner` (`mining`), `pool` (`mining`) | `/etc/lataris/rpc/<name>`, `<name>:<password>` (root, 0600; the directory 0700) | that service alone: systemd's `LoadCredential=` hands it to the unit, which reads it with `--node-cookie=%d/node-rpc` |
| Their salted hashes | `/etc/lataris/rpc/<name>.rpcauth`, and `rpcauth = [ … ]` at the top of `/etc/lataris/lataris.toml` (root:lataris, 0640) | the node |
| The faucet wallet's password | `/etc/lataris/faucet-wallet.password` (root, 0600) | the faucet, as a systemd credential |
| The metrics password's bcrypt hash | `/etc/lataris/caddy.env` (root, 0600) | Caddy, through systemd |
| The metrics password | `/etc/prometheus/lataris-metrics.password` (root:prometheus, 0640), status machine | Prometheus |

The RPC users: a service's role allows the methods that service needs and nothing more, so a compromised
explorer can read the chain but not stop the node, spend, or change its peers. The hashes are
`<name>:<role>:<salt>$<HMAC-SHA256(salt bytes, password)>` (latarisd's `--rpcauth`); `rpc-credentials.sh`
computes them without the node, keeps a user whose role did not change, draws a new password when it did,
and deletes the users of services the machine no longer runs. `lataris-cli rpcauth <name> <role>` prints a
password and its line for a user of the operator's own.

## The Docker variant
A single node, without this kit, from the published release's signed image: `docs/DOCKER.md`. What follows is the kit's own
Docker variant, for the roles of a public service.

Every role is also a profile of `contrib/deploy/roles.compose.yml`, built from the checked-out commit by
`contrib/deploy/Dockerfile` (no release keys needed; the operator trusts the checkout instead of signatures).
```sh
contrib/deploy/render.sh --target docker <machine>
contrib/deploy/provision.sh --rendered contrib/deploy/out/<machine> --metrics-password-file ~/metrics.password
```
With a docker-rendered directory, `provision.sh` does steps 1–6 above, writes the containers' secrets with
`docker-secrets.sh`, and runs `docker compose --env-file out/<machine>/compose.env -f contrib/deploy/roles.compose.yml up -d --build`.
Docker Engine with the compose plugin must be installed first (https://docs.docker.com/engine/install/debian/).
What differs from the native variant:
- **The region hint's country file** is kept by a `region-refresh` container (profile `explorer`, a pinned curl
  image, no capability, no credential) that fetches DB-IP's file now and every 30 days into the `region`
  volume, which the explorer mounts read-only; the web wallet's static build is in the Caddy image
  (`/srv/wallet`, built by `Dockerfile`'s web stage).
- **Images** from public registries are pinned by digest (`name:tag@sha256:…`) in `roles.compose.yml`,
  `staging/compose.yml` and the `Dockerfile`'s base images; moving one is a reviewed change of that digest.
- **Secrets** are in `DOCKER_SECRETS_DIR` (`/etc/lataris/secrets`, 0700, root): `caddy.env` (0600, read by
  the compose command), `metrics.password` and `alertmanager.yml` (root:65534, 0640, for the Prometheus images'
  `nobody`), `node.toml` (the services' node's settings with the RPC users' hashes) and `rpc/<name>` (each
  client's own password), both root:10001, 0640, for the runtime image's user. Each file is mounted only into
  the container that uses it; a client's credential at `/run/secrets/node-rpc`.
- **Networks.** `front`: Caddy (at `DOCKER_CADDY_IP`) and what it passes requests to, with the monitoring.
  `back`: latarisd and only its RPC clients (the explorer, the wallet service, the pool, the miner); the
  node's metrics reach Caddy and Prometheus through a relay that forwards the metrics port only
  (`node-metrics`, `seed-metrics`). `wallet` (no way out): the faucet, its wallet service, `faucet-init` and
  the miner. The node's administrator is its cookie, in the node's volume, which no other container mounts.
- **The firewall.** Docker's published ports (Caddy's 80, 443, 9443; a seed's P2P port; the pool's miner
  port) do not pass through the host's input rules: the rendered `nftables.conf` leaves forwarding to Docker
  and filters only what reaches the host itself (SSH included). Nothing else is published (Prometheus and
  Alertmanager on 127.0.0.1). The per-source limits on new connections apply to the native variant only.
- **Visitors' addresses over IPv6.** Without IPv6 enabled in Docker, an IPv6 visitor reaches Caddy through
  Docker's proxy and shows the proxy's address: the explorer's and faucet's limits would count all of them
  as one. Enable IPv6 in Docker (`daemon.json`), or prefer the native variant for the explorer and faucet.
- **Wallets** live in volumes (`lataris_wallet`, `lataris_secrets`, `lataris_recovery`); the faucet's words
  are in `recovery`, which only `faucet-init` mounts. Take them offline, then delete them:
  `docker run --rm -it -v lataris_recovery:/r:ro alpine cat /r/wallet.created.json`, then
  `docker run --rm -v lataris_recovery:/r alpine shred -u /r/wallet.created.json`.
- **Backups**: `docker run --rm -v lataris_wallet:/v:ro -v "$PWD":/out alpine tar -C /v -cf - . | zstd | age -r <recipient> > wallet.tar.zst.age`
  with the faucet's containers stopped (`docker compose … stop faucet walletd miner`).

## Run a listening node
The three seeds are the testnet's only nodes that take inbound connections; every other node (and every
service machine of this kit) connects out. Anyone can add capacity by running a relay: a `latarisd` that
listens, relays blocks and transactions and serves compact block filters. It needs a machine that stays up, a
few GB of memory and disk, and TCP 47433 open inbound (the firewall, and the router if there is one).
```sh
mkdir -p ~/.lataris && cp contrib/deploy/relay/relay.toml ~/.lataris/lataris.toml    # p2pbind 0.0.0.0, 60 connections, filters
latarisd --network testnet --conf ~/.lataris/lataris.toml
```
As a service, give it the node unit of this kit (`systemd/lataris-node.service`, which is hardened and has
`LimitNOFILE=65536`) with `--conf=` pointing at that file. Check from another machine that
`nc -vz <your address> 47433` connects, and on the relay that `lataris-cli getnetworkinfo` shows inbound
connections after a while. The relay's address is learned by other nodes through address gossip; nothing has
to be registered with the project. Do not run a relay on a machine that holds a wallet you care about: it
is an open port. The desktop app has the same setting as a switch ("Accept incoming connections", with the
port-forwarding steps).

## Staging: the rehearsal on one machine
Two rehearsals. `staging.sh up` rehearses the testnet's code paths on regtest (below). `staging.sh --main up` rehearses
**main on its real parameters** (`staging/site.main.env`: its genesis, ports and rules; its own Compose project
`lataris-staging-main`, output `staging/out-main`, image tag `local-main`): the services come up and
`scripts/staging_smoke.sh --network main` checks them: block 0 is main's published genesis hash, the explorer is synced at
height 0, the web wallet's page and its service's tip name main and that genesis, the pool answers, the status page
lists every service up and none for a faucet, and no faucet or maker site exists. **No block is mined on main's
rehearsal, and no override makes it possible**: main's blocks must carry real RandomX-LTR work and a time after the
genesis (2026-12-14T15:14:30Z), and a switch that eased either would have to live in the
node's consensus code, which no build may carry. What needs a chain (a claim, a payment, a pool share, the wallet's
history, the demo maker's quote) runs on the regtest rehearsal, the same kit code with another network name. The
rehearsal's nodes never look up the real seeds (`noseeds`, rendered when `ACME_CA=internal`).
`contrib/deploy/staging/` runs every role of the Docker variant on one machine, on **regtest** (blocks on
demand), with Caddy's own CA and `*.lataris.test` names. Its secrets are drawn by the same
`docker-secrets.sh`, with the services' RPC users and roles (explorer `read`, pool `mining`, walletd `wallet`,
miner `mining`, and the shop's wallet service `wallet`). Around the roles it adds what the smoke test needs:
a user's node connected to the seed only, with its wallet service (the desktop wallet's pair) and the
desktop wallet's page at https://desktop.lataris.test (`wallet.lataris.test` is the web wallet's own site,
served by the explorer's Caddy site as in public); a shop's wallet service with the point of sale at
https://pos.lataris.test; a client container with an address of its own.
```sh
contrib/deploy/staging/staging.sh up         # render, build (through scripts/heavy.sh), start; waits for health
scripts/staging_smoke.sh                     # or: contrib/deploy/staging/staging.sh smoke
contrib/deploy/staging/staging.sh down       # stop; delete its containers, volumes, networks and output
```
The rehearsal is the Compose project `lataris-staging` (`DOCKER_PROJECT` in `staging/site.env`, which
`render.sh` also writes into its `compose.env`), never a real deployment's `lataris`: `up`, the smoke test,
`down` and a `docker compose` run by hand with that `compose.env` all name it. `staging.sh` passes the
machine's profiles as `--profile` flags, so a `--profile tools` (the smoke test's second client, `down`)
adds to them: given alone, it would replace `COMPOSE_PROFILES`, and the project would not load (the user's
node depends on the seed). `down` also removes whatever still carries the project's label (a container a
stopped smoke test left, a rehearsal whose output is gone), checks that nothing is left, and can run again.
The regtest rehearsal also runs the demo swap maker (profile `maker`: `ltr-maker` and a regtest Bitcoin Core, built
from the release the Dockerfile pins by SHA-256): the smoke test's `maker` step fetches `/v1/info` and a signed quote over
HTTPS, and sees a quote below the maker's minimum refused. `ltr-maker` speaks plain HTTP to its own nodes on loopback
only, as on the real machine; in the rehearsal they are other containers, so a relay (`maker-loopback`) holds the
maker's network namespace and forwards the two RPC ports from `127.0.0.1`. A whole swap needs a taker's wallet and mined chains on both
sides; `scripts/swap-e2e.sh` runs one. The smoke test's steps, each PASS or FAIL with the reason: the chain set up (110 blocks to the faucet);
the website over HTTPS (HSTS with preload, its CSP naming the status host, `/status`, `www` redirecting,
`security.txt` as plain text); the explorer synced, a block arriving as a server-sent event, its rate limit
counted per client (this machine refused, a second client not, a forged `X-Forwarded-For` no help); a
faucet claim paid and confirmed in the explorer; the user's wallet, whose node knows only the seed, holding
the payout; the point of sale: signed in with its token, an invoice paid by the user's wallet,
`getbalances` refused; a miner's shares accepted by the pool; `status.json` all up and readable by the
website's origin, and the incident notes file served beside it (a note added with `lataris-incident` appears);
the web wallet's site and the wallet service behind it, same-origin (the wallet's CSP and
`camera=(self)`, every other site `camera=()`, the tip, a history and the raw payout, the fee floor, a
transaction broadcast through the service and found in the seed's mempool, the region hint, no explorer
route reachable from that origin, and no request in Caddy's or the explorer's log); each installable app's web
manifest reachable over HTTPS; and last, the explorer's own RPC
user, from the explorer's container: a read call works, `stop` is refused, and the node runs on, not
restarted. It opens no browser: the status page's drawing and each app's install prompt are for a browser
test, with the names mapped to 127.0.0.1 and the CA from `staging.sh ca` trusted (`staging.sh --help`). Caddy
listens on 127.0.0.1:443 and :80 (`STAGING_HTTPS_PORT`, `STAGING_HTTP_PORT`).

The rehearsal also runs on GitHub's runners, weekly, on `v*` tags and by hand
(`.github/workflows/rehearsal.yml`, job `staging`): `staging.sh up`, the smoke test with every step, `down`, then
the seed memory test (`seed-memory.sh` against the image `up` built (and in the job `staging-main`, the main rehearsal and the same test with
main's seed settings and 768 MiB of its proof-of-work caches taken from the limit: `seed-memory.sh --network main`), after `cargo build -p ltr-functional-tests
--example seed_load`). A failed run keeps the container logs and the three scripts' output as the `staging-logs`
artifact.

## Incident notes and the heartbeat
**Incident notes.** The status page (`/status` on the website) can show notes the operator writes: what is
wrong, what is being done, when it is over. They live in one file, `incidents.json`, next to `status.json`
(`/var/lib/lataris-status/public/` natively, the `status-public` volume in Docker), served at
`https://status.lataris.com/incidents.json` to the website's origin (the same CORS as `status.json`). The
probe never touches it; the website draws the open notes above the live status and the resolved ones of the
last days below it. The file is public: plain text, no links, no addresses (the tool refuses a link).
```sh
lataris-incident add --title "Explorer is slow" --body "Blocks are indexed late. We are looking at it." --affects Explorer
lataris-incident update <id> --state identified --body "A fix is being deployed."
lataris-incident resolve <id>            # or: remove <id>; list; check
# Docker: docker compose … exec status-probe python3 -I /app/incident.py --file /public/incidents.json add …
```
A note has `id`, `title`, `body`, `state` (`investigating`, `identified`, `monitoring` or `resolved`),
`started`, `updated`, `resolved` (Unix seconds, `null` until resolved) and `affects` (service names as the
status page spells them). The schema is in docs/STATUS.md; every change is validated and renamed into place, so
the page never reads half a file. Before the first note the file is empty (natively `provision.sh` writes it;
in Docker it appears with the first note, and a reader treats 404 as no notes).

**The heartbeat.** Nothing outside the testnet watches the status machine itself. A free monitor that expects a
ping and alerts when it stops does (healthchecks.io's free plan, a self-hosted Uptime Kuma, a cron monitor of
any provider): create a check that expects a ping every 5 minutes and alerts after 10, and give its ping URL
to `provision.sh` on the status machine, from a file so it never sits on a command line:
```sh
( umask 077; printf '%s\n' 'https://hc-ping.com/<your check>' > ~/heartbeat.url )
contrib/deploy/provision.sh --rendered out/website … --heartbeat-url-file ~/heartbeat.url
shred -u ~/heartbeat.url
```
`lataris-status-heartbeat.timer` then asks that URL every 5 minutes, but only while `status.json` is less than
3 minutes old: a machine that is down, or a probe that stopped, sends nothing, and the monitor alerts. The URL
is kept root-only (`/etc/lataris/heartbeat.url`) and handed to the unit as a systemd credential; running
`provision.sh` again without `--heartbeat-url-file` removes it. The Prometheus `Watchdog` alert (below) can be routed to
the same monitor.

## Monitoring and alerts
Prometheus on the status machine scrapes, every 15 s: its own node exporter (with the status probe's
results through the textfile collector), and on every other machine, over HTTPS to port 9443 with the
metrics password, the node exporter (`/node`), latarisd (`/latarisd`) and the pool (`/pool`). On each
machine the programs serve their metrics on loopback only; Caddy's metrics site passes them on to
`MONITOR_SOURCES` only (`remote_ip`, and the firewall), with basic authentication. The rules
(`templates/prometheus/lataris.rules.yml`, tested by `lataris.rules.test.yml` with promtool):

| Alert | When |
|---|---|
| `TargetDown` | any scrape target unreachable for 5 minutes (machine, Caddy or program down) |
| `NodeDown` | a latarisd target unreachable for 3 minutes |
| `NoNewBlock` | no node has a block newer than `ALERT_NO_BLOCK_MINUTES` (20) for 5 minutes |
| `NodeBehind` | a node 3 blocks behind the highest for 10 minutes |
| `FewPeers` | a node with fewer than `ALERT_MIN_PEERS` (2) peers for 15 minutes |
| `NodeHealthWarning` | a node's own health warning (`low_disk`, `stale_tip`, `clock_offset`, …) for 15 minutes |
| `DiskAlmostFull` | a file system above `ALERT_DISK_PERCENT` (85 %) for 10 minutes |
| `ServiceDown`, `ServiceDegraded` | the status probe finds a public service down for 5 minutes, or degraded for 30 (explorer, faucet, website, pool, each seed's P2P port) |
| `FaucetBalanceLow` | the faucet's wallet holds fewer than `ALERT_FAUCET_MIN_PAYOUTS` (50) payouts for 10 minutes |
| `FaucetBudgetExhausted` | the faucet has given its whole hourly budget, hour after hour, for 2 hours: one actor may be claiming from many addresses, and other visitors get nothing. The faucet's log names the networks claiming most |
| `StatusProbeStale` | no probe round for 5 minutes (status.json no longer current) |
| `RebootRequired` | a machine has had an installed update waiting for a restart (`/run/reboot-required`, read by the status probe) for 24 hours; a warning, see "Upgrades" |
| `Watchdog` | always firing: route it to a heartbeat service, which then tells when the alerting itself stops |

With `ALERT_EMAIL_TO` set, Alertmanager mails alerts (the SMTP password: `provision.sh
--smtp-password-file`). Without it, alerts show at http://127.0.0.1:9093 through the SSH tunnel above, and
`render.sh` warns that the alerts reach nobody.

Two things watch from outside the machines. The `Watchdog` route is the way to know the status machine itself is
down. `.github/workflows/uptime.yml` runs on GitHub every 30 minutes (at :07 and :37): it reads
`https://status.lataris.com/status.json` and fails when a service is not `up` or the file is older than 10
minutes, or when the website, the web wallet or the explorer does not answer (three tries, a minute apart). It
holds no secret. A failed run is mailed by GitHub to whoever last changed the workflow's schedule (their
notification settings, Actions, decide whether it arrives). Started by hand with "rehearse" it fails on purpose, to
show that the notice arrives.

## Rate limits and what bounds abuse
Caddy's standard build has no request rate limiting. What bounds each service:

| Service | Limits |
|---|---|
| Explorer | its own per-visitor API limit (20/s, bursts of 100) and 512 connections in all; per-visitor through Caddy's `X-Forwarded-For` |
| Wallet service (same process) | per visitor: 5 requests/s (bursts of 40), 20,000 keys per 10 minutes, 8 MiB of transaction data per minute, 1 broadcast per 10 s (bursts of 3); 4 block reads from the node at once overall; at most 200 keys, 1,000 history entries, 50 txids, 2 MiB of answer and a 1 MiB transaction per request (docs/EXPLORER.md) |
| Faucet | per address and per network (1 and 3 claims a day), an hourly budget for everyone, a proof-of-work stamp, per-visitor API limits; all by the visitor's address through Caddy |
| Website, status | static files: no limit beyond the firewall's |
| Pool | 1,024 connections, 32 per IP, timeouts (docs/POOL.md §9) |
| Seeds | latarisd's own peer limits (200 connections in all on a seed, `maxconnections` in its settings) |
| Every machine (native) | the firewall: per source (an IPv4 address, or an IPv6 /64) and port, at most 30 new connections a minute (bursts of 60) for SSH, P2P and the pool; 300 a minute for HTTPS over TCP and for new QUIC flows (UDP 443); sshguard for repeated SSH failures |
| Every Caddy site | request headers within 10 s, a whole request within 60 s, idle keep-alive connections closed after 2 minutes (an explorer event stream over HTTP/1.1 is therefore reopened by the page every minute; HTTP/2 streams are not cut) |
| Explorer, faucet (through Caddy) | a request body of at most 16 KiB, read whole by Caddy before the request is passed on: a client sending its body slowly holds a Caddy connection, never one of the service's |

### The machines themselves
- **Caddy's admin API** listens on a Unix socket, `/run/caddy/admin.sock` (mode 0600, in a directory only
  Caddy's user may enter), never on `localhost:2019`, where any program on the machine could replace the
  configuration. `systemctl reload caddy` reaches it there. In the Docker variant it is
  `/tmp/caddy-admin.sock` inside Caddy's container (`docker compose exec caddy caddy reload --config
  /etc/caddy/Caddyfile`).
- **Caddy's unit** gets a sandbox from `systemd/caddy-lataris.conf`: a read-only system with
  `/var/lib/caddy` writable, no home directories, private `/tmp` and devices, no new privileges, and of the
  capabilities only `CAP_NET_BIND_SERVICE` (Debian's unit also grants `CAP_NET_ADMIN`, for larger QUIC
  buffers, which is dropped).
- **Loopback only.** The explorer, the wallet service, the faucet, the miner and a shop's point of sale may
  exchange packets with this machine's own addresses only (`IPAddressDeny=any`, `IPAddressAllow=localhost`):
  each talks to the node, the wallet service or Caddy on the same machine and to nothing else. The node, the
  pool (miners connect to it) and the status probe (it checks the public sites) are not limited this way.
- **One user for the faucet and its wallet service** (`lataris-faucet`), on purpose: the wallet service's only
  credential is its cookie, which it writes readable by its own user alone, and the faucet needs it. Apart,
  the faucet would still hold the cookie and the wallet's password, which is the wallet's whole power.
- **The firewall** accepts, besides what each role needs, the ICMP that IP needs (errors, path MTU, neighbour
  discovery), multicast listener discovery (MLD, from link-local sources), and DHCPv6 answers (from a
  link-local server, port 547 to 546) for providers that assign IPv6 addresses that way.

## Upgrades
- **A new release**: download it, then on each machine `provision.sh --rendered … --release <new>`. It verifies
  the release, unpacks it beside the old one, switches `/opt/lataris/current` and restarts the services. **Upload
  `latest.json` and its signature files** (`latest.json.<name>.sig`, one per maintainer who signed, at least two:
  docs/RELEASE.md, "Signing") with the release to the website machine: provision.sh installs them at the
  website's root (`https://lataris.com/latest.json`, which the desktop apps read once a day), and says so, with
  a warning when fewer than two signature files came. They are not in the tarball: the signatures are made
  offline, after the build. Without them the apps' update notice stays off. The release's Android APKs are not
  served from here: they are files of the GitHub release (the website's Download page links them).
  Seeds one at a time, then the explorer, faucet, pool. **Rollback**:
  `ln -sfn /opt/lataris/<old> /opt/lataris/current && systemctl restart 'lataris-*'`.
- **Configuration**: change site.env or a template, render, `provision.sh --skip-release`.
- **Debian and Caddy** update themselves (security updates; no reboot). After a kernel update
  (`/run/reboot-required` exists) reboot the machines one at a time, seeds first. The status probe reports that
  file, and the `RebootRequired` alert warns when a machine has waited for a day.
- **Memory limits.** Every unit of `systemd/` has `MemoryHigh` (the service is slowed past it) and `MemoryMax`
  (it is ended and started again past it) and an `OOMScoreAdjust`: the node has 4G and 5G and -500, so when the
  machine itself runs out of memory the kernel ends the other programs first; the miner is ended before them
  (500). `check.sh` fails if a unit lacks a limit or the node is not the last to be ended. Caddy's drop-in
  has 1G and 1536M.
- **Kernel settings.** `provision.sh` writes `/etc/sysctl.d/60-lataris.conf`: `kernel.yama.ptrace_scope = 1`
  (a service cannot read another's memory) and `kernel.kptr_restrict = 1` (kernel addresses stay out of
  `/proc`). `check.sh` looks for both lines in `provision.sh`.
- **A testnet reset** (a new genesis or rules, docs/TESTNET.md): stop the node units, delete
  `/var/lib/lataris/devnet` (the chain), `/var/lib/lataris-explorer/devnet` (the explorer's index) and the
  pool's ledger, keep the faucet's wallet (its coins of the old chain are gone with it, the wallet itself
  works on the new chain), start again. Announce it first.

## Backups
| What | Where it is | How it is kept |
|---|---|---|
| The faucet wallet's 24 words | `/root/lataris-faucet-recovery.json` (first run only) | taken offline at once, then the file shredded (below) |
| The faucet wallet's password (and the words, while on the machine) | `/etc/lataris/faucet-wallet.password` | `ssh root@faucet.lataris.com lataris-backup-secrets > faucet-secrets.tar.age` on the operator's machine, to offline media; check it there (`age -d -i key.txt faucet-secrets.tar.age \| tar -tv`) |
| The faucet's wallet and state | `/var/lib/lataris-faucet` | `lataris-snapshot.timer`, weekly: the services stopped for the copy (seconds), the archive encrypted to `BACKUP_AGE_RECIPIENT`, the newest `BACKUP_KEEP` kept in `/var/backups/lataris` |
| The pool's ledger (what miners are owed) | `/var/lib/lataris-pool/ledger.jsonl` | the same timer |
| The node's identity key, per network (light clients pin its fingerprint, [P2P-16]) | `/var/lib/lataris/main/p2pidentity.key`; the testnet's `/var/lib/lataris-testnet/devnet/p2pidentity.key` | the same timer, which `provision.sh` enables on every machine (also one with no faucet, pool or maker, as main's seed), without stopping anything: `<host>-identity-<time>.tar.zst.age` (and `lataris-testnet-snapshot` for the testnet's), encrypted like the others; a node whose key file is missing gets a warning in the timer's log. **For main this snapshot is the only copy** (main has no faucet, so no `lataris-backup-secrets`): copy it off the machine with the others. The testnet's key is also in the testnet's `lataris-testnet-backup-secrets` archive. It cannot be made again: a node whose key is lost gets a new identity at its next start, and every installed app then refuses it as authenticated until a release pins the new fingerprint (docs/INCIDENT_RESPONSE.md, "Lost seed identity key") |
| The chain; the explorer's index | `/var/lib/lataris`; `/var/lib/lataris-explorer` | not backed up: rebuilt from the network (`lataris-snapshot --node` makes one of the chain by hand, stopping the node) |
| Configuration | `contrib/deploy/site.env` and the repository | git; secrets are drawn again on a new machine |

**The recovery words, at the end of the first run on the faucet machine.** Whoever has them can spend the
faucet's coins, so they leave the server at once. `provision.sh` ends with this instruction while the file
exists. Either:
- `ssh -t root@faucet.lataris.com lataris-take-faucet-words` shows the words once (and a passphrase, if the
  wallet has one), asks to copy them offline (paper, or an encrypted store kept offline), and shreds the file
  only once `SHRED` is typed; anything else keeps it; or
- `lataris-backup-secrets` as in the table above (encrypted, with the wallet's password), checked offline,
  then on the server: `shred -u /root/lataris-faucet-recovery.json`.

The snapshot service runs as root with the least root needs here: it reads the services' state directories
(`CAP_DAC_READ_SEARCH`, no other capability), writes `/var/backups/lataris` only, has no network, and asks
systemd to stop and start the services. Copy the snapshots off the machine (they are encrypted; the servers
cannot read them back): `rsync root@faucet.lataris.com:/var/backups/lataris/ ./backups/faucet/`.

### Restoring
1. On the operator's machine: `age -d -i key.txt faucet-…tar.zst.age > faucet.tar.zst`; copy it to the server.
2. On the server: `lataris-restore faucet.tar.zst` (`lataris-restore --check faucet.tar.zst` checks it
   alone). Before anything changes it checks every entry of the archive as GNU tar, the program that
   unpacks it, lists it: each must be a plain file or a directory inside one state directory (no absolute
   path, no `..`, no link, device or pipe), and GNU tar must read the archive without a complaint (a
   damaged block it would skip could hide entries), or nothing is unpacked. It unpacks with the same tar
   into a root-only staging directory under `/var/lib` (owned by root, not by the archive's owners),
   checks what it unpacked again (the one directory, only files and directories), stops the services
   using that directory, keeps the current one as
   `<dir>.before-restore-<time>`, moves the staged copy into place with its owner set, and starts them.
3. The node's identity key: `lataris-restore <host>-identity-….tar.zst` (decrypted as in 1). The archive may
   hold only `lataris-identity/<network>/p2pidentity.key`, 32 bytes each, or it is refused. It stops the node
   (and what follows it), keeps the key it replaces as `p2pidentity.key.before-restore-<time>`, installs the old
   one owned by the node's user with mode 0600, and starts them; the node then proves the identity the
   apps pin again (check: `getnetworkinfo`'s `p2p_fingerprint` is the one in `crates/ltr-light/src/pins.rs`).
   It refuses a link at the node directory, the network's folder or the key (the node's user owns that
   directory), and anything at the key's place that is not a plain file, and writes nothing outside it; a key
   that is already the archive's is given the node's user and mode 0600. The services it stopped are started
   again however it ends (done, failed or interrupted), on either kind of restore. The testnet's: `lataris-testnet-restore`; its key is also in the
   testnet's secrets archive (put it back with the testnet node stopped, owned by `lataris-testnet`, mode 0600).
   After any restore, delete the decrypted archive from the server (`shred -u <archive>.tar.zst`): only the
   encrypted copies stay.
4. A faucet machine rebuilt from nothing: provision it, stop `lataris-faucet` and `lataris-walletd`, put
   the old password back in `/etc/lataris/faucet-wallet.password` (from the secrets archive), restore the
   snapshot, start them. Without a snapshot, restore the wallet from its words
   (`ltr-wallet-cli … call createwallet` with `mnemonic`, docs/WALLET.md): the coins come back with a rescan.

## Rotating secrets
| Secret | How |
|---|---|
| The node administrator's RPC password | delete `/etc/lataris/node-rpc.env`, run `provision.sh --skip-release` (draws a new one, restarts the node) |
| A service's RPC password (`explorer`, `explorer-wallet`, `walletd`, `miner`, `pool`) | delete `/etc/lataris/rpc/<name>` and `/etc/lataris/rpc/<name>.rpcauth`, run `provision.sh --skip-release`: a new password for that service, the new hash in the node's settings, the node and the service restarted. Docker: the same under `/etc/lataris/secrets/rpc/`, then `provision.sh` again |
| The faucet wallet's password | below |
| The metrics password | a new one on every machine: `provision.sh --skip-release --metrics-password-file new` (Caddy's hash, Prometheus' copy) |
| The point of sale's token (a shop) | docs/POS.md |
| TLS keys | Caddy renews by itself; to replace a key now, delete the name's directory under `/var/lib/caddy/.local/share/caddy/certificates/` and `systemctl reload caddy` |
| SSH keys | add the new key to `~/.ssh/authorized_keys`, log in with it, then remove the old one; `ssh-guard.sh keys` (as root) lists what sshd would accept |
| A machine believed compromised | treat its secrets as known: rebuild it from a fresh Debian 12 or 13 (new SSH host keys, new RPC users, a new administrator password), and for the faucet move the coins to a new wallet |

The faucet wallet's password goes from one root-only file to the wallet service, never on a command line
(written from the wallet's API, docs/WALLET.md `changepassword`):
```sh
systemctl stop lataris-faucet lataris-miner
( umask 077; printf 'ltr-%s' "$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')" > /etc/lataris/faucet-wallet.password.new )
python3 -I - <<'EOF'
import base64, json, urllib.request
read = lambda p: open(p).read().strip()
auth = base64.b64encode(read("/var/lib/lataris-faucet/devnet/wallet/.cookie").encode()).decode()
body = {"jsonrpc": "2.0", "id": 1, "method": "changepassword",
        "params": {"old": read("/etc/lataris/faucet-wallet.password"), "new": read("/etc/lataris/faucet-wallet.password.new")}}
req = urllib.request.Request("http://127.0.0.1:47434/", json.dumps(body).encode(),
                             {"Content-Type": "application/json", "Authorization": "Basic " + auth})
print(json.load(urllib.request.urlopen(req)).get("error") or "changed")
EOF
mv /etc/lataris/faucet-wallet.password.new /etc/lataris/faucet-wallet.password
systemctl start lataris-faucet lataris-miner
```
Then make a new secrets backup from the operator's machine ("Backups").

## Incidents
docs/INCIDENT_RESPONSE.md is the process (severity, roles, communication). On the testnet:
- **A service is down** (`ServiceDown`, `TargetDown`): `systemctl status <unit>`, `journalctl -u <unit> -n 200`;
  Caddy's errors are in `journalctl -u caddy`. Restart the unit; if a release caused it, roll back (above).
- **No new block** (`NoNewBlock`): check that the faucet machine's miner runs and its node has peers; a
  network-wide stall with miners running is an S1 candidate (INCIDENT_RESPONSE.md, "The S1 path").
- **The explorer refuses a block** (`ServiceDegraded`, `/api/health` gives the reason): docs/EXPLORER.md,
  "What an explorer can and cannot tell you"; a block the explorer refuses but nodes accept is a bug report.
- **Faucet abuse or a stuck payout**: lower `FAUCET_HOURLY_BUDGET` or raise `FAUCET_POW_BITS` in site.env and
  provision again, or stop `lataris-faucet`; a stuck batch: docs/TESTNET.md ("Paying a claim at most once").
- **A flood**: the firewall's per-source limits and the programs' own; a larger one needs the provider's
  filtering. Static sites can go behind a CDN; the explorer's live events cannot be cached.
- **Repeated SSH attempts**: sshguard blocks them; `journalctl -u sshguard` lists the blocks. With
  `ADMIN_SOURCES` set, nothing else reaches SSH at all.
- **A seed misbehaves or is lost**: point its DNS name at nothing (or another seed) at once; nodes ask the
  DNS seeds only when they know few peers, so the testnet keeps working on the other two.
- **A DNS or registrar account is taken over**: the domain's names can point anywhere. Recover the account
  through the provider, check every record and the DS record against this guide, and announce it.
- **A vulnerability**: SECURITY.md (and `/.well-known/security.txt`); nothing about it in public channels
  until fixed.

## ADR 0011: the stale-rate measurement

ADR 0011 (one-minute blocks on main) stays **proposed** until one figure is measured. Its exit criterion
reads: "on a three-continent testnet the measured stale rate is below 2 %". If the rate is not below 2 %,
the ADR's alternative is 2.5-minute blocks. The emulated run (`scripts/propagation.py`: six nodes on three
emulated continents, blocks filled to 1.55 M WU) gave an expected stale rate of 0.19 % with warm mempools
and 0.48 % with cold ones, at 60 s blocks. The ADR asks for the same method on servers in three regions,
because real links lose packets and jitter and real machines differ. The three seeds are those servers.
The measurement informs the decision; deciding the ADR is for the project's maintainers.

`contrib/deploy/adr0011/stale_rate.py` runs the measurement from the operator's machine over SSH. Its
tests: `python3 -I contrib/deploy/adr0011/stale_rate_test.py` (the parsers, the stale-rate and delay
arithmetic against a worked example, the preflight checks, the stop-on-interrupt logic and `--dry-run`),
and shellcheck on the seed-side helper `stale_rate_remote.sh`.

### What it measures
- On each seed it starts two transient systemd units, for the length of the run and nothing else:
  - `ltr-adr0011-miner-<run>`: `ltr-miner` on the seed's own node. It runs as a dynamic user at idle CPU
    priority, so it never slows the node's handling of blocks. A coinbase tag names the seed.
  - `ltr-adr0011-events-<run>`: records the node's `/events` stream (`block`, `disconnect`). Each event
    is stamped with the seed's own clock.
- For each block a seed mines, it times how long each other seed's node takes to connect it. This is
  `propagation.py`'s delay: how long the other node keeps mining on the old tip.
- A stale block is one that a seed connected, or its miner found, but that is not on the final chain.
- From these it computes, with `propagation.py`'s definitions:
  - the delay median, p90 and max, and the slowest node per round;
  - the expected stale rate, with equal shares and work-weighted, at 30 s (the testnet's spacing), 60,
    150 and 600 s blocks.
- It also reports two more figures:
  - the counted stale rate, with a one-sided 95 % upper bound;
  - ADR 0011's own formula `1 − e^(−d/T)`, with `d` the median slowest node per round.
- The testnet has 30 s blocks, not 60 s. A block's chance of going stale grows with its delay relative to
  the spacing, so a rate counted at 30 s is about twice the rate at 60 s. The summary gives the counted
  rate as measured and scaled to 60 s (× interval / 60, a first-order approximation).
- The first hour of mining (`--warmup`) is left out. The seeds' miners add hash rate, and the difficulty
  (half-life 30 minutes) takes about that long to follow. Until it does, blocks come faster than 30 s and
  go stale more often.

### Before running
- **The seeds.** Three seeds in three regions far apart; the emulation used Europe, North America and
  East Asia. Each runs `lataris-node.service` on the testnet, out of initial sync, at the same tip (within
  one block). They must be **connected directly to each other**: each seed's `addnode` lists the other two
  (the rendered `lataris.toml` does). Preflight refuses to start otherwise.
- **Clocks.** chrony (installed by `provision.sh`) must be synchronised, with an offset within 10 ms
  (`--max-clock-offset-ms`). Delays between regions are about 50–300 ms, so a few milliseconds of offset
  is a few percent of a delay.
- **On each seed.** `curl`, `bash` 5, `systemd-run`, `/usr/local/bin/ltr-miner` and
  `/etc/lataris/node-rpc.env` (the node administrator's credential). The operator logs in as root by key, or
  as a user with sudo without a password (`sudo -n`), from an address `ADMIN_SOURCES` allows when it is set.
  Preflight also refuses a machine that runs the faucet, explorer, wallet service or pool.
- **An address to mine to.** The testnet faucet's address is a good choice: the coins are then given
  away rather than lost.
- **Time.** 7 hours by default: 1 hour of warm-up and 6 hours measured (about 720 blocks), plus a few
  minutes.
- **Cost.** All CPUs but one on each seed are busy for that time, at idle priority. Nothing else is
  spent: the blocks are small. Avoid burstable instances, because mining uses up their CPU credits.
- **The testnet's users.** Tell them before the run. At the start of the run, blocks come faster. After
  it, blocks come slower until the difficulty falls back. If the seeds were most of the hash rate, expect
  slow blocks for an hour or two after the run, and possibly the `NoNewBlock` alert.
- **Where to run it.** Run it in `tmux` or `screen` on a machine that stays up. If that machine goes
  away, the units still stop by themselves 30 minutes after the planned end, and `collect` then gathers
  what was recorded.

### Commands
From a checkout of the repository:
```sh
A=tlt1...                                     # the address to mine to
python3 -I contrib/deploy/adr0011/stale_rate.py run --dry-run --address "$A" --ssh-user ops   # prints every command, runs none
python3 -I contrib/deploy/adr0011/stale_rate.py preflight --address "$A" --ssh-user ops
python3 -I contrib/deploy/adr0011/stale_rate.py run --address "$A" --ssh-user ops --regions EU,US,AS
```

| Setting | Default |
|---|---|
| Seeds | `SEED1_HOST` to `SEED3_HOST` from `contrib/deploy/site.env` (`--seeds a,b,c` to change) |
| `--duration` | `7h` |
| `--warmup` | `1h` |
| `--threads` | `balance`: each seed's threads come from a 10 s benchmark, so the three regions have about the same hash rate. `auto` uses all CPUs but one; `N` or `N,N,N` sets them |
| `--settle` | 180 s after the miners stop, for the last blocks to arrive |
| Status | every 10 minutes |

`--ssh-opt Port=2222` or `--ssh-opt IdentityFile=~/.ssh/ops` passes options to ssh. Use `--no-sudo`
when the SSH user is root and sudo is not installed.

The results go to `./adr0011-<run>/` (`--out` to change):

| File | Contents |
|---|---|
| `summary.md` | the figures and the reading |
| `result.json` | every figure, with `propagation.py`'s field names where they exist |
| `raw.json` | everything collected; `analyse --out DIR` recomputes from it |
| `run.json` | the run's settings |
| `preflight.json` | what preflight found |

### Reading the result
| Figure in `summary.md` | What it says |
|---|---|
| Stale blocks counted, at the testnet's ~30 s blocks | The measured stale rate, with a 95 % upper bound. Harsher than at 60 s: below 2 % here means below 2 % at 60 s |
| The same at 60 s blocks, first order | The counted rate × interval / 60: the figure the exit criterion names |
| Expected at 60 s, work-weighted and equal shares | `propagation.py`'s model, from the measured delays. Comparable with the emulated 0.19 % (warm) and 0.48 % (cold) |
| ADR 0011's formula at 60 s | `1 − e^(−d/T)` with `d` the median slowest node per round: the ADR's harsher estimate (emulated: 0.34 % warm, 1.01 % cold) |

The summary ends with one of three readings against the 2 % criterion:
- **below**: the counted rate's 95 % upper bound at 60 s and the model's 60 s figure are both below 2 %;
- **above**: the counted rate at 60 s, or the model's 60 s figure, is at or above 2 %;
- **inconclusive**: there are too few blocks to bound the counted rate below 2 %. Run longer.

How many blocks are enough: with no stale block, 74 blocks bound the 60 s figure below 2 %. With 7 stale
blocks in 720 (about 1 % at 30 s), the bound is 0.91 %. With 14 stale blocks in 720, it is 1.51 %.

The reading is a measurement. Accepting ADR 0011, or choosing 2.5-minute blocks, is the maintainers'
decision.

Also check these fields:

| Field | What it shows |
|---|---|
| `negative_delays` | clock error larger than a delay |
| `incomplete_rounds` | blocks a seed connected only during a reorganisation |
| `reorgs` | reorganisations per seed |
| `found_by_others` | blocks other miners found: they count on the chain, but their delays are not measured, and the work-weighted model assumes the hash rate is at the seeds |
| `seeds_connected_at_end` | whether the seeds were still connected to each other at the end |
| `miner_summary` | each miner's own found, accepted and rejected counts |

What it does not cover:
- **Block size.** Testnet blocks carry only the testnet's own transactions, so the measured delays are
  those of small blocks: mostly latency, not bandwidth. The emulated run used blocks of 1.55 M WU,
  twice main's 800,000 WU, and stays the bound for full blocks.
- **The miner's own switch.** Delays run from the moment the miner's node connects the block, as in
  `propagation.py`. The miner's own switch to the new block (a long-poll, milliseconds) is not included.

### Stopping and cleaning up
- **Ctrl-C** (or SIGTERM or SIGHUP) stops the miners at once and waits for the last blocks; a second
  Ctrl-C skips the wait. It then stops the recorders and computes from what was recorded; the result
  shows `"interrupted": true`.
- **After a crash of the operator's machine,** `stale_rate.py collect --out ./adr0011-<run>` stops the
  run's units if they still run, then collects and computes.
- **To stop everything the measurement may have left on the seeds,** run `stale_rate.py stop`. It stops
  every `ltr-adr0011-*` unit and deletes the copied RPC credentials in `/run/ltr-adr0011`. By hand on a
  seed: `sudo systemctl stop 'ltr-adr0011-*'`.
- **What stays on each seed:**
  - the helper, `/var/tmp/ltr-adr0011/stale_rate_remote.sh`;
  - until collection, the event log `/var/tmp/ltr-adr0011/<run>/events.log`, which collection deletes
    unless `--keep-remote` is given;
  - the miner's log, in the journal (`journalctl -u 'ltr-adr0011-miner-*'`).
- **Nothing in the node's configuration or data changes.**
  - The script sends the node only read-only calls: `getblockchaininfo`, `getnetworkinfo`, `getpeerinfo`,
    `gethealth`, `validateaddress`, `getblockhash`, `getblock`.
  - `ltr-miner` uses `getblocktemplate` and `submitblock`, like any miner.
  - The node's administrator credential is read from `/etc/lataris/node-rpc.env` on the seed. It goes to
    `curl` on a file descriptor, and to the miner through a root-only environment file in
    `/run/ltr-adr0011/<run>/`, which is deleted when the miner stops. It never leaves the seed and never
    appears on a command line.

## Checking the kit
`contrib/deploy/check.sh` changes nothing and deploys nothing. It renders every machine of both networks' settings
(stand-ins for the operator's values) for both variants, the testnet on main's machines, and both staging rehearsals, then runs: `caddy
validate` on every Caddyfile, `promtool check config` and `promtool test rules` (the alert rules fire and
stay quiet where they should), `amtool check-config` with and without mail, `nft -c` on every firewall (in a
user namespace), `systemd-analyze verify` on every unit and drop-in (stand-in programs) and `systemd-analyze
security` on the explorer's, `docker compose config` for every machine, the single-host kit and the
rehearsal, shellcheck on every script, and the status probe's tests. It also checks what the kit promises:
the firewall's per-/64 and QUIC limits and `ADMIN_SOURCES`; the sshd drop-in (its values winning over a
main file that says the opposite, with `sshd -T`) and both lock-out guards; the RPC credentials (files,
modes, HMACs, the node's settings, kept, rotated and removed) and each unit loading its own; the explorer's
user; the Docker secrets' modes and owners (as root under `fakeroot`) and the networks (only the node's
clients share one with it; Caddy is on `front` only); `security.txt`; HSTS with preload; that no
documentation site is left; Caddy's admin API on its socket only, its timeouts, the faucet's and explorer's
body caps and the sandbox of its unit; the loopback-only units; the point of sale's `--public-url https://`
in its unit and in staging; the firewall's MLD and DHCPv6 rules; sshd's values for the user who ran sudo (a
`Match` block for one user); Caddy's apt key against generated keys (a subkey missing or a key added is
refused) and the repository pin; the recovery words never overwritten; `lataris-restore --check` on archives
with absolute, `..`, link, device and second-directory entries, and entries hidden behind a damaged block; `render.sh` refusing an unknown setting;
every public image pinned by digest; the single-host kit's RPC users (`rpc-init`); the desktop release
workflow (only `v*` tags, the `release` Environment, no cached `target/`, no secret in `$GITHUB_ENV`, the
signing tool pinned by checksum, actionlint) and the Android one (the four signing secrets required, the keystore written
late and deleted, release-mode APK checks); `/latest.json` and its `.sig` files served by Caddy itself with their
content types and `no-cache`, and provision.sh's installing them at the website's root; and, when a built `lataris-cli` has the `rpcauth` command, that
it computes the same hash as `rpc-credentials.sh` and that `rpc-init`'s users match their passwords.

It also checks the wallet service's pieces: the `wallet.` site (its policy, the camera allowed there and
nowhere else, the proxy naming only `/api/wallet/v1/*` and `/api/region`, no log), the seeds' 200
connections and filters and the service nodes' `nolisten`, the explorer's second credential (role `wallet`,
only `broadcast.rs` sends), the seed's `nofile` limits, the region refresh (against a local file: a good
download replaces the file by a rename, a bad one leaves it) and its unit and timer, the incident tool, the
heartbeat (it pings only while the status file is fresh, and the URL is never on a command line), and the
README's DNS list and relay section.

For both networks it also checks that the ports are `crates/ltr-primitives/src/network.rs`'s, that main renders no
trace of the testnet, the faucet or the maker, that the testnet's hosts take `testnet-`, that an instance's files hold no
plain name and share no unit or user with main's, that main's Caddy accepts the instance's sites (and an empty
`conf.d`), that main's firewall opens the testnet's ports only with `TESTNET_ALONGSIDE=yes`, that the maker's settings
are the demo's (and Sepolia's once SwapLock is set), that the maker's SwapLock code hash is the release's pin, that
every host name of both settings files is in this README's DNS list, and that the refusals (a faucet or a maker on main,
a Docker instance, a missing Bitcoin Core pin) hold. The one-server layout ("One server to start") is rendered for both
networks and checked the same way (Caddy with the testnet's sites, the firewall, Prometheus, the units), with every
rendered system-users file loaded by `systemd-sysusers` and `fixed-seeds.sh` listing a shared address once.

What it cannot check without servers: `provision.sh` on a Debian 12 or 13 machine (it is checked by shellcheck,
and its parts by the tests above), certificates being obtained, and the images and containers running (the
staging rehearsal does that). Debian 12's own Prometheus (2.42), Alertmanager (0.25) and nftables (1.0.6)
packages, which the native variant installs, are older than the versions the checks use; the rendered
files use nothing newer than those support, as far as their documentation says. On Debian 13 (checked on
2026-12-13 in a `debian:trixie-slim` container: the packages, Caddy's repository with apt 3's signature check, OpenSSH
10 with the kit's drop-in, sshguard's journal reader and parser on OpenSSH 10's `sshd-session` messages, systemd 257
verifying every unit and loading the system users, Prometheus 2.53, Alertmanager 0.28, nftables 1.1.3, Python 3.13)
the one-server layout's files pass the same checks.
