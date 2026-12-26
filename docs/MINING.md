# Mining Lataris: RandomX-LTR on the CPU, solo or through a pool

Status: the main network has been live since 2026-12-14. Blocks 1 to 4,320 paid no reward; since block 4,321
(mined on 2026-12-17) every block pays 5 LTR plus fees ([SUBSIDY-1]), and a reward can be spent after 1,000
blocks. Everything here also runs on the test network and regtest. Figures in §5 are measurements on one named
machine, not promises for any other.

## 1. What mines Lataris

Proof of work is **RandomX-LTR** ([POW-1]–[POW-4], ADR 0022): RandomX version 2 with the Lataris Argon2 salt
`LTR/RandomX/1`, over the **120-byte** header ([HASH-3], SPEC §6):

```
version (u32) ‖ prev (32) ‖ merkle_root (32) ‖ witness_root (32) ‖ time (u64) ‖ bits (u32) ‖ nonce (u64)
```

All integers are little-endian; `time` is at byte 100 and `nonce` at byte 112. The hash is keyed by an earlier
block's id: every 4,096 blocks on main (2,048 on the test network) the key moves to a newer block, 128 blocks (64)
after that block, so miners learn it ahead ([POW-2]). A header meets the target when its RandomX-LTR hash, read
as a big-endian number, is at most the target ([POW-3]). The block's id stays `SHA256d(header)`.

RandomX runs random programs of 64-bit integer and floating-point instructions over a 2 GiB dataset built from
the key, the kind of work general-purpose processors do best. There are two ways to compute it:

| Mode | Memory | Speed | For |
|---|---|---|---|
| **Fast** | about 2.1 GB (the 2,080 MiB dataset) plus 2 MiB per thread | about a millisecond a hash per thread | mining |
| **Light** | 256 MiB (the cache) plus 2 MiB per thread | about 8 to 15 times slower | verifying, and mining on smaller machines |

**Fast mining needs about 2 GB of memory.** A computer with less mines in light mode, much more slowly. There is
no GPU miner: RandomX is built from the operations CPUs do best.

| Way | What it talks to | Who is paid |
|---|---|---|
| Solo | your node's `getblocktemplate` / `submitblock` | your address, whole blocks |
| Pool | a pool speaking the Lataris pool protocol v2 (`docs/POOL.md`) | the pool; it owes you by PPLNS |
| Together, without an operator (test network and regtest only) | your node, and other miners' nodes of a share chain (`docs/P2POOL.md`) | every miner of the last 4,320 shares, directly in the block |

## 2. Solo mining

Run a node (`latarisd --network testnet`, see `docs/TESTNET.md`) and point the miner at it:

```sh
cargo build --release -p ltr-miner
ltr-miner --network testnet --address <your tlt1… address> --threads 6
```

- `--mode auto` (the default) mines in fast mode when the machine has 3 GiB of memory available, in light mode
  otherwise; `--mode fast` or `--mode light` chooses. `--large-pages` asks for large pages for the dataset and
  scratchpads, which is faster where the system grants them (Linux: `vm.nr_hugepages`; Windows: the "Lock pages
  in memory" right), and falls back quietly.
- The miner reads the node's RPC cookie from `<datadir>/<network>/.cookie` (`--datadir`, default
  `~/.lataris`), or uses `--node-rpcuser`/`--node-rpcpassword`; `--node-url` defaults to
  `http://127.0.0.1:<the network's RPC port>/`.
- One thread keeps a `getblocktemplate` long-poll open, so new work arrives at once on a new block and within
  about 5 s of new transactions. The template carries the key (`seed_hash`) and, once its block exists, the next
  epoch's (`next_seed_hash`). When the key changes, the workers drop their virtual machines and the dataset is
  rebuilt for the new key on every thread (a few seconds), so memory never holds two datasets.
- Each worker thread has its own RandomX virtual machine and puts `tag ‖ worker ‖ extranonce` in its coinbase,
  so no two threads hash the same header. Hashes are pipelined: each one starts the next input's scratchpad.
- A mining thread that ends, or whose RandomX fails, is started again by itself while the others go on: after 1 s,
  then after a pause that doubles up to 60 s. The log says so once, with the reason. After 8 failures of one thread
  in a row (about two minutes) the miner ends with an error (exit code 1), so that a service manager can start it
  afresh (`Restart=on-failure`); a thread that ran for 10 minutes in between starts a new count.
- `--threads` defaults to every CPU; `--blocks N` stops after N accepted blocks; `--tag` sets the coinbase tag;
  `--stats-secs` the hash-rate log interval.
- `ltr-miner --bench 20` prepares a dummy key and measures the hash rate for 20 s without a node (`--threads`,
  `--mode` and `--large-pages` apply).

The desktop app's "Mine testnet coins" runs the same miner with a share of the cores, in fast mode on a computer
with 8 GB of memory or more and 3 GB free when mining starts, in light mode otherwise.

## 3. Pool mining

```sh
ltr-miner --network testnet --pool pool.example:47450 --user <your tlt1… address> --worker rig1
```

- `--user` is your payout address; it is checked against `--network` before connecting, and the pool checks it
  again. `--worker` is a label. `--shares N` stops after N accepted shares.
- The miner asks for protocol version 2 and reconnects with a backoff (1 s doubling to 60 s) if the pool goes
  away, including when the connection drops or the pool does not answer within 30 s during `subscribe` or
  `authorize`. The wait starts from 1 s again after a connection that brought an accepted share or lasted a
  minute. Every address the pool's name has is tried. It stops only when the pool answers the first `authorize`
  with error 29 (address not valid for the pool's network), 24 (not authorized) or −32602 (bad parameters).
  Ctrl-C or SIGTERM ends it within about a second, also while it connects or waits for the pool's answer.
- A connection that no longer works is closed and a new one opened: when nothing has come from the pool for 4
  minutes although the miner asked for a sign of life each minute (it repeats its `authorize`, which any pool
  of this protocol answers), when a share has had no answer for 3 minutes, or when there has been no usable job
  for 2 minutes (none came, or the pool finds every share of the newest one stale). Finding no share for a long time is no reason: a slow computer keeps its connection. There is
  one connection at a time, and shares found on an earlier one are not sent on the next.
- After a share that is a block the threads rest for up to 2 s, until the pool's next job comes; without one
  they go on with the job they have.
- If a mining thread is lost, or RandomX keeps failing for 5 minutes, the miner starts its threads and its
  connection again by itself: after 10 s, then after a pause that doubles up to 5 minutes, from 10 s again once it
  has run well for 10 minutes. It ends with an error (exit code 1) only when the pool refuses the address.
- The log never holds up the mining: when nobody takes it (text selected in a Windows console, a stopped
  terminal), lines are dropped and counted.
- Shares are found at the job's `share_target` (set by the pool's vardiff, about one share per 10 s); when a share
  is also a block, the pool submits it to its node.
- The pool's coinbase pays the pool; the pool owes you by PPLNS (`docs/POOL.md` §8). **Paying out is a manual
  step by the operator in the reference pool**; choose a pool operator you trust.
- To run a pool: `docs/POOL.md` §11.

**Without an operator.** On the test network and regtest, `ltr-miner --p2pool` mines together with others with no pool
in between: the blocks pay every miner directly. `docs/P2POOL.md` says how to start it and what it needs.

## 4. What a node pays to check

A node checks every header's RandomX hash in light mode: about 15 ms a header on a desktop, on every core during
initial sync (a year of main is about 2.1 core-hours). It keeps at most two 256 MiB caches, the current and the
next (or previous) key's (`--randomxcaches 1` halves that, and `--profile small` sets it). Light clients check a
window and samples (`docs/LIGHT.md`).

## 5. Measured

**Machine:** a laptop with an AMD Ryzen 5 5600H (6 cores, 12 threads, 16 MB L3), on AC power, Linux 7.1.5 (Kali), release build (`cargo build --release -p ltr-miner`), 2026-12-11. Each figure is **one**
run of `ltr-miner --bench 20`, which prepares a dummy key (the dataset in fast mode, the cache in light mode) and
hashes for 20 s; another project's miner used about two cores during the runs. Laptop clocks and temperatures
vary, so treat them as indications, not specifications.

| Threads and mode | Memory | Hash rate | Command |
|---|---|---|---|
| 12 threads, fast mode | 2.1 GB | 1.68 kH/s | `--bench 20 --threads 12 --mode fast` |
| 8 threads, fast mode | 2.1 GB | 1.81 kH/s | `--bench 20 --threads 8 --mode fast` |
| 1 thread, fast mode | 2.1 GB | 0.58 kH/s | `--bench 20 --threads 1 --mode fast` |
| 12 threads, light mode | 256 MB | 0.41 kH/s | `--bench 20 --threads 12 --mode light` |
| 1 thread, light mode | 256 MB | 0.07 kH/s | `--bench 20 --threads 1 --mode light` |

- Fast mode is memory-bound: RandomX wants 2 MiB of L3 cache per thread, and this CPU has 16 MB, so 8 threads beat 12.
- Preparing the key took 4.1 s with 12 threads (the dataset build), 27 s with one, and 0.3 s in light mode (the cache).
- Light mode is about 8 times slower per thread than fast mode here (69 against 584 hashes a second).
- A node checks a header in light mode in about 15 ms (docs/BENCHMARKS.md, "RandomX-LTR proof of work").

The expected time to find a block is `floor(2^256 / (target + 1)) / hash rate` ([CHAIN-1]'s work formula);
`getblocktemplate` returns the current `target`. Difficulty moves with the network's total hash rate ([DIFF-1]),
so no time per block is given here.

## 6. Tests

- `cargo test -p ltr-randomx`: the Lataris vectors (`testdata/randomx/vectors.json`) under the JIT and the
  interpreter, the pipelined calls, re-keying, and the engine's cache rules. `scripts/randomx_upstream_vectors.sh`
  runs upstream's own test program on the vendored sources; `scripts/randomx_cross.sh` checks the vectors with
  go-randomx, an independent implementation.
- `cargo test -p ltr-miner`: the RandomX search (exactly the nonces at or below the target, pipelined hashes equal
  single ones); solo mining against an in-process regtest node that checks RandomX, through the library and
  through the binary; the binary's `--pool` mode against a scripted pool, and against
  pools that go silent, never answer a share, refuse a block, send no job, or change the key in the middle of a
  session (`bins/ltr-miner/tests/pool_session.rs`); the binary's `--p2pool` mode (`docs/P2POOL.md` §7).
- `cargo test -p ltr-pool`: the pool, including `ltr-miner`'s pool mode mining through it (`docs/POOL.md` §12).
