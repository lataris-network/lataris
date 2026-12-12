# The devnet

The devnet is the network for running Lataris for real on one machine: 30-second blocks at real
difficulty (ASERT, SPEC [DIFF-1]), mined by `ltr-miner`. Parameters are in SPEC §6.1.

## Local devnet
```sh
devnet/up.sh --build    # release-build the programs and web apps, then start (later: devnet/up.sh)
devnet/down.sh          # stop everything, keep the data; --wipe also deletes devnet/data
python3 -I devnet/devnet.py check    # the end-to-end success check (below)
```
`up.sh` starts these processes from `target/release`. Everything binds to 127.0.0.1. Data and logs go
in `devnet/data` (mode 0700; `DEVNET_DIR` moves it), and pid files in `devnet/data/run`. `down.sh` stops
each process by its pid file and never by name.

| Process | Follows | Ports (127.0.0.1) |
|---|---|---|
| node 1 | | RPC 47432, P2P 47433, metrics 47436 |
| node 2 | node 1 (`--addnode`) | RPC 47442, P2P 47443, metrics 47446 |
| node 3 | nodes 1 and 2 | RPC 47452, P2P 47453, metrics 47456 |
| `ltr-miner` (2 threads, `DEVNET_MINER_THREADS`; `DEVNET_MINER_MODE` is its `--mode`, `fast`, `light` or `auto`) | node 3 | |
| `ltr-explorer` | node 2 | http://127.0.0.1:47435/ |
| `ltr-walletd` alice, web wallet | node 1 | 47434 |
| `ltr-walletd` bob, web wallet | node 3 | 47454 |

Node 1 and alice use the devnet's default ports, so `lataris-cli --network devnet --datadir
devnet/data/node1 …` needs no `--rpcport`. On first start `up.sh` creates both wallets. Each gets a
random password and its 24 words, saved in `devnet/data/<name>.password` and `<name>.mnemonic` (mode 0600;
devnet coins are worthless). The miner pays alice's address labelled `Mining`. `up.sh` prints both
web-wallet sign-in links; `ltr-wallet-cli --network devnet --datadir devnet/data/alice weburl` prints alice's
again. Coinbase coins can be spent after 100 blocks.

## The end-to-end success check
`python3 -I devnet/devnet.py check` runs on a devnet that `up.sh` started. It checks, in order:
1. every process is running, every node has two peers, and all three nodes agree on the tip;
2. it waits for alice's mined coins to mature (100 blocks);
3. it pays bob 12.5 LTR **from alice's web wallet, in Chromium** (Playwright,
   `apps/wallet-web/e2e-devnet/pay.spec.ts`): sign-in link, Send, review, password, send. Then it opens the
   payment in the explorer, which follows another node, so the payment has crossed P2P;
4. the payment confirms on all three nodes: the block is on each active chain, holds the transaction, and
   bob's output is unspent. Both wallets agree;
5. **a reorganisation over P2P.** Node 3, the miner's node, runs `invalidateblock` on the payment's block.
   The miner builds a longer branch, and nodes 1 and 2 reorganise onto it. The payment confirms again in a
   different block on every node, nobody is banned ([P2P-10]), and the explorer and bob's wallet follow;
6. **`kill -9`** of node 2 (the explorer's node), 40 s down while mining continues, then a restart with
   the same command line. It catches up, agrees on the tip and the payment's output, and the explorer
   recovers.

Each line carries the time of day and the seconds since the check started; the check ends with
`SUCCESS CHECK PASSED` or, at the first step that fails, `FAIL: …` and `SUCCESS CHECK FAILED`. A passing run
from a fresh `devnet/up.sh` (miner on 2 threads) looks like this, abridged; times, process ids and hashes
differ on every run, and most of the time goes to waiting for 100 blocks:
```
[12:00:00 +    0s] devnet at …/devnet/data; payment 12.5 LTR from alice's web wallet to bob
[12:00:00 +    0s] ok: node1 is running (pid 4101)
…
[12:00:00 +    0s] ok: node 3 has 2 peers
[12:00:00 +    0s] ok: all nodes at 000000024c4e6789… height 1
[12:31:50 + 1910s] ok: alice can spend 50.00000000 LTR at height 100
[12:31:50 + 1910s] paying through the web wallet in Chromium (Playwright) …
[12:31:54 + 1914s] ok: the web wallet sent the payment and the explorer page showed it
[12:31:54 + 1914s] ok: explorer has it (in the mempool); bob's output is 568c1a033d1f8c97…:0
[12:32:54 + 1974s] ok: confirmed in block 101 (00000007efcc98ea…) on nodes 1, 2 and 3
[12:32:56 + 1976s] ok: bob's wallet: +12.5 LTR confirmed; alice's: confirmed
[12:32:56 + 1976s] node 3 invalidated block 101; the miner now builds a branch from 100
[12:34:22 + 2062s] ok: the payment confirmed again in block 101 (00000005cd0ffbe4…) on all three nodes
[12:34:22 + 2062s] ok: no node banned another
…
[12:34:27 + 2067s] killed node 2 with SIGKILL (pid 4128); mining continues meanwhile
[12:35:09 + 2109s] restarted node 2 (pid 4377) with the same command line
[12:35:09 + 2109s] ok: after the hard kill node 2 is at height 105 with the others, and the payment's output is unspent in the same block on all three
[12:35:09 + 2109s] ok: the explorer, which follows node 2, is back and still shows the payment
[12:35:09 + 2109s] SUCCESS CHECK PASSED
```

Screenshots of the browser steps (overview, review, sent, explorer) are written to `LTR_E2E_SHOTS` when it
is set.

## Docker
`devnet/docker-compose.yml` runs the same devnet in containers. The image copies in the host's
`target/release` binaries and the built web apps, so Rust never compiles inside Docker. The base image
is `debian:trixie-slim`, and the programs need glibc 2.34 or later.
```sh
devnet/up.sh --build && devnet/down.sh      # or build the four packages and both apps yourself
docker compose -f devnet/docker-compose.yml up -d --build
docker compose -f devnet/docker-compose.yml exec alice ltr-wallet-cli --network devnet --datadir /data weburl
docker compose -f devnet/docker-compose.yml --profile monitoring up -d    # adds Prometheus on :9090
docker compose -f devnet/docker-compose.yml down        # -v also deletes the chain and the wallets
```
The containers sit on their own network (172.29.47.0/24), with nodes at .11, .12 and .13. Inside it the
nodes bind to all addresses (`--rpcbind 0.0.0.0 --allow-nonloopback-rpc --p2pbind 0.0.0.0`). Only node 1's
RPC and metrics, alice's wallet service and the explorer are published, and only on 127.0.0.1, at the
native devnet's ports. Run one devnet or the other, or move the ports with `DEVNET_RPC_PORT`,
`DEVNET_METRICS_PORT`, `DEVNET_WALLET_PORT`, `DEVNET_EXPLORER_PORT` and `DEVNET_PROMETHEUS_PORT`.

Services reach a node with its cookie: each node's volume is mounted read-only where they need it. The
miner container creates alice's wallet on first start, keeping the password in its own volume. It then
mines to her address, calling her wallet service with `ltr-wallet-cli call --rpcconnect 172.29.47.21`. The
wallet service accepts that name in `Host` only because it is started with `--allow-host 172.29.47.21`.

Checked with Docker 28.5 and Compose 2.40 (host ports moved to 484xx):
- all six containers came up healthy, and each node had two peers;
- the miner created alice's wallet and mined blocks 1–3 at 8.7 MH/s (one thread, with the SHA-256d proof of
  work of the time: RandomX-LTR replaced it on 2026-12-11, ADR 0022), and all three nodes followed;
- the explorer answered `/api/health`;
- Prometheus (`prom/prometheus:v3.5.0`) scraped all three nodes (`up`), and `ltr_chain_height` was 3 on
  each.

## Metrics
`latarisd --metricsport <port>` serves Prometheus text format 0.0.4 at `http://<rpcbind>:<port>/metrics`.
There is no authentication: the endpoint is read-only and binds where the RPC server binds. Scrape
configurations are in `devnet/prometheus/native.yml` (for up.sh) and `devnet/prometheus/docker.yml`.

| Metric | Type | Meaning |
|---|---|---|
| `ltr_info{network,version}` | gauge | always 1 |
| `ltr_uptime_seconds` | gauge | since start |
| `ltr_chain_height`, `ltr_chain_headers` | gauge | active tip; best known header |
| `ltr_chain_tip_time_seconds` | gauge | the tip's timestamp |
| `ltr_chain_difficulty`, `ltr_chain_next_difficulty` | gauge | the tip's and the next block's difficulty (exact, 3 decimals; as in the explorer) |
| `ltr_chain_changes_total` | counter | blocks connected or disconnected since start (reorganisations show as jumps) |
| `ltr_mempool_transactions`, `ltr_mempool_vsize_vbytes`, `ltr_mempool_fees_units`, `ltr_mempool_max_vsize_vbytes` | gauge | mempool contents and limit |
| `ltr_sigcache_entries`, `ltr_sigcache_hits_total` | gauge, counter | signature cache: transactions verified on mempool entry and waiting for their block, and block transactions that skipped a second verification ([POL-10]) |
| `ltr_mempool_added_total` | counter | transactions accepted since start |
| `ltr_peers{direction}` | gauge | `inbound`, `outbound` |
| `ltr_p2p_bytes_total{direction}` | counter | `sent`, `received` |
| `ltr_p2p_active` | gauge | 1 while networking is on |

A process test (`bins/latarisd/tests/regtest.rs`, `prometheus_metrics`) checks the values and the format.

## Difficulty: how ASERT behaves

ASERT sets every block's target from how far the chain is behind its schedule (negative when
ahead): `target = anchor_target × 2^(time behind schedule / half-life)`. On the devnet the
half-life is 1,800 s, which is 60 blocks. Two consequences follow from the formula, and the
measurements below show both:

- **A drop in hash rate is absorbed quickly.** Slow blocks put the chain behind schedule fast, and
  difficulty falls by 2× for every 1,800 s it falls behind.
- **A rise is absorbed only as fast as the chain gets ahead of schedule.** Difficulty doubles
  only once the chain is 60 blocks' worth (1,800 s) ahead, and each fast block gains less than
  30 s. A hash rate `r` times too high needs at least `60 × log2(r)` blocks; in practice
  absorbing a 2× rise takes about 250 blocks. A shorter half-life would react faster and be
  noisier; the devnet keeps 1,800 s and its genesis difficulty is set near one miner thread
  instead (ADR 0005, amendment 2).

### Simulation
`crates/ltr-consensus/tests/asert_sim.rs` mines with the real `next_bits` and a simulated miner of a
chosen hash rate. Time runs in 0.1 s ticks, and each tick finds a block with the exact probability a
real miner has. Each table is the mean of 20 seeded runs (integer arithmetic only, reproducible), with
the run starting a year after the genesis timestamp. To print the tables:
`cargo test -p ltr-consensus --test asert_sim -- --nocapture`.

```
½ the genesis hash rate, blocks 2–201 (mean of 20 runs)
  blocks      block time   difficulty at end (×genesis)
     2–26      55 s       0.788
    27–51      47 s       0.665
    52–76      39 s       0.607
    77–101     34 s       0.582
   102–126     35 s       0.552
   127–151     33 s       0.532
   152–176     30 s       0.528
   177–201     32 s       0.516

2× the genesis hash rate, blocks 2–201 (mean of 20 runs)
  blocks      block time   difficulty at end (×genesis)
     2–26      16 s       1.128
    27–51      17 s       1.273
    52–76      21 s       1.392
    77–101     22 s       1.499
   102–126     23 s       1.603
   127–151     25 s       1.678
   152–176     26 s       1.736
   177–201     26 s       1.805

Steady; 2× hash rate from block 202; back to 1× from block 402 (mean of 20 runs)
  blocks      block time   difficulty at end (×genesis)
     2–26      29 s       1.006
    27–51      29 s       1.006
    52–76      30 s       1.009
    77–101     30 s       1.004
   102–126     30 s       1.004
   127–151     32 s       0.975
   152–176     29 s       0.973
   177–201     30 s       0.972
   202–226     15 s       1.106
   227–251     17 s       1.240
   252–276     19 s       1.373
   277–301     20 s       1.495
   302–326     22 s       1.605
   327–351     25 s       1.678
   352–376     23 s       1.783
   377–401     25 s       1.869
   402–426     51 s       1.540
   427–451     42 s       1.355
   452–476     38 s       1.248
   477–501     37 s       1.168
   502–526     34 s       1.119
   527–551     31 s       1.093
   552–576     30 s       1.086
   577–601     31 s       1.073
```

The steady run also checks that ASERT keeps time: after 600 blocks with two hash-rate steps, the chain's
elapsed time is within 1,800 s of 600 × 30 s.

### A real run
Recorded with the SHA-256d proof of work of the time (RandomX-LTR replaced it on 2026-12-11, ADR 0022; the run
is to be redone). One `latarisd` and `ltr-miner --threads 2 --blocks 201` on a fresh devnet chain, on a 12-core
x86-64 machine with SHA-NI. The miner did 17.2 MH/s on average, about 1.85× the hash rate the genesis difficulty
assumes (one thread). The machine was running other builds and tests at the same time, so the rate varied
from 13.7 to 20.5 MH/s between windows. `scripts/chainstats.py --window 25`:

```
devnet: blocks 2–201, target spacing from the network's parameters
  blocks        mean  median  difficulty    hash rate
     2–26     14.6s   12.0s      1.151×    19.92 MH/s
    27–51     21.7s   13.0s      1.242×    14.87 MH/s
    52–76     25.4s   20.0s      1.323×    13.68 MH/s
    77–101    18.4s   14.0s      1.459×    20.45 MH/s
   102–126    26.2s   20.0s      1.508×    15.29 MH/s
   127–151    28.1s   21.0s      1.572×    14.79 MH/s
   152–176    27.5s   23.0s      1.572×    14.86 MH/s
   177–201    23.2s   20.0s      1.680×    18.60 MH/s
  all 200 blocks: mean 23.1 s, median 16.5 s, from block 1 to 201: 4626 s
miner: found 201 accepted 201 rejected 0 | 79.46 G hashes in 4630.277 s = 17.16 MH/s
```

This matches the simulation's "2× the genesis hash rate" table. Difficulty climbed steadily, from 1.15× to
1.68× (simulated: 1.13× to 1.81×). Block times rose towards 30 s and dropped again when the hash rate went
up in the last window. All 201 blocks were accepted, none were stale, and no extranonce rolls were needed.
