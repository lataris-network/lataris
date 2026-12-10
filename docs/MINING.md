# Mining Lataris: solo CPU, solo GPU, pool

Status: **pre-launch, unaudited**. Everything here runs on devnet and regtest today; main is not
launched. Figures in §5 are measurements on one named machine, not promises for any other.

## 1. What mines Lataris

Proof of work is `SHA256d` of the **120-byte** header ([HASH-3], SPEC §6):

```
version (u32) ‖ prev (32) ‖ merkle_root (32) ‖ witness_root (32) ‖ time (u64) ‖ bits (u32) ‖ nonce (u64)
```

All integers are little-endian; `time` is at byte 100 and `nonce` at byte 112. A hash meets the
target when its digest, read as a big-endian number, is at most the target ([BLK-1]).

- **No SHA-256 ASIC sold today can mine Lataris, and existing SHA-256 pools and Stratum v1 cannot carry
  its jobs.** Those chips search a 32-bit nonce in an 80-byte header. Lataris keeps the 120-byte
  header (ADR 0017, option A). Lataris is mined by CPUs and GPUs (and FPGAs, if someone
  writes a bitstream; none exists in this project).
- Bytes 0–63 of the header hold no field the search changes, so a miner compresses them once (the
  **midstate**) and pays three SHA-256 compressions per nonce: the second header block (which holds
  time and nonce), a block of padding only, and the second SHA-256.
- The nonce is 64 bits, so one header gives 2^64 tries; extra nonces in the coinbase witness give more
  headers (they change `witness_root`, never `merkle_root`, [TX-1], [BLK-3]).

There are three ways to mine, all with `ltr-miner`:

| Mode | What it talks to | Who is paid |
|---|---|---|
| Solo CPU | your node's `getblocktemplate` / `submitblock` | your address, whole blocks |
| Solo GPU | the same, with GPU workers (build feature `gpu`) | your address, whole blocks |
| Pool | a pool speaking the Lataris pool protocol v1 (`docs/POOL.md`), CPU and/or GPU | the pool; it owes you by PPLNS |

## 2. Solo CPU mining

Run a node (`latarisd --network devnet`, see `docs/DEVNET.md`) and point the miner at it:

```sh
cargo build --release -p ltr-miner
ltr-miner --network devnet --address <your tlt1… address> --threads 6
```

- The miner reads the node's RPC cookie from `<datadir>/<network>/.cookie` (`--datadir`, default
  `~/.lataris`), or uses `--node-rpcuser`/`--node-rpcpassword`; `--node-url` defaults to
  `http://127.0.0.1:<the network's RPC port>/`.
- One thread keeps a `getblocktemplate` long-poll open, so new work arrives at once on a new block
  and within about 5 s of new transactions. Each worker thread puts `tag ‖ worker ‖ extranonce` in its
  coinbase, so no two threads hash the same header, and rolls the extranonce every 2^32 nonces.
- `--threads` defaults to every CPU; `--blocks N` stops after N accepted blocks; `--tag` sets the
  coinbase tag; `--stats-secs` the hash-rate log interval.
- `ltr-miner --bench 20` measures the CPU hash rate for 20 s without a node (`--threads` applies).

The SHA-256 code is the `sha2` crate's, which uses the CPU's SHA extensions (SHA-NI on recent AMD and
Intel CPUs) when present; without them it falls back to portable code, which is slower (not
measured here).

## 3. Solo GPU mining

GPU mining is behind the cargo feature `gpu` (off by default, so the normal build has no GPU
dependencies). It uses **wgpu** on **Vulkan**:

```sh
cargo build --release -p ltr-miner --features gpu
ltr-miner --gpu-list                 # the Vulkan devices
ltr-miner --gpu-verify 64            # compare every GPU with the CPU hasher, then exit
ltr-miner --gpu-bench 20             # hash rate of every GPU over 20 s, then exit
ltr-miner --network devnet --address <tlt1…> --gpu            # solo, every hardware GPU
ltr-miner --network devnet --address <tlt1…> --gpu-device 1 --threads 4   # one GPU plus 4 CPU threads
```

- `--gpu` uses every hardware Vulkan device; software renderers (llvmpipe) are listed but never used.
  `--gpu-device N` (repeatable) picks devices by their `--gpu-list` index. With a GPU, CPU threads
  default to 0; give `--threads` to mine on both.
- How it works: the CPU computes the midstate of header bytes 0–63 and the second message block; the
  kernel (`bins/ltr-miner/src/sha256d.wgsl`, its compression function written out in straight-line
  code by `gpu.rs`) hashes one nonce per GPU invocation, 2^24 nonces per dispatch (`--gpu-batch`),
  and reports nonces at or below the target. **Every reported nonce is hashed again on the CPU** before
  it becomes a share or a block, so a driver bug can waste time but cannot send a wrong result; a
  nonce the CPU does not confirm is logged and counted.
- A dispatch stores up to 1,024 hits. When more nonces meet the target (a pool share target far easier
  than the GPU), the range is searched again in halves until every hit is reported, so no share or
  block in a dispatch is dropped; a call returns at most 1,024 hits and the next one resumes after the
  last.
- When a GPU is opened (for mining, `--gpu-bench` or `--gpu-verify`) it is checked against the CPU
  first: 4,096 digests over two headers, one range across the 2^32 boundary of the nonce's low word,
  and a planted search hit. A device that differs is refused with an error instead of mining at full
  speed and finding nothing.
- `--gpu-verify N` hashes N random headers × 4,096 nonces on each GPU and compares every digest with
  the CPU hasher (some ranges cross the 2^32 boundary of the nonce's low word), and checks that a search
  finds a planted hit. Run it once on a new machine or driver.
- GPU workers also work in pool mode (`--pool … --gpu`).

### Drivers
wgpu needs a Vulkan driver. Nothing has to be installed for the build itself. On Debian-based systems
(Kali included) Mesa's Vulkan drivers are in the package **`mesa-vulkan-drivers`**: RADV for AMD,
NVK for NVIDIA (with the `nouveau` kernel driver), ANV for Intel. `vulkan-tools` adds `vulkaninfo`,
which is not needed (`ltr-miner --gpu-list` shows what wgpu sees). NVIDIA's proprietary driver brings
its own Vulkan driver; it was **not tested** here.

On the machine measured in §5 both GPUs worked with what was already installed, no package added:
Mesa 26.1.6 RADV for the AMD Radeon (Renoir/Vega iGPU) and Mesa 26.1.6 NVK for the GeForce RTX 3050
Laptop GPU (kernel `nouveau`, Linux 7.1.5).

## 4. Pool mining

```sh
ltr-miner --network devnet --pool pool.example:47450 --user <your tlt1… address> --worker rig1
```

- `--user` is your payout address; it is checked against `--network` before connecting, and the pool
  checks it again. `--worker` is a label. `--shares N` stops after N accepted shares.
- The miner reconnects with a backoff (1 s doubling to 60 s) if the pool goes away, including when the
  connection drops or the pool does not answer within 30 s during `subscribe` or `authorize`. It stops
  only when the pool answers `authorize` with error 29 (address not valid for the pool's network), 24
  (not authorized) or −32602 (bad parameters).
- Shares are found at the job's `share_target` (set by the pool's vardiff, about one share per 10 s);
  when a share is also a block, the pool submits it to its node.
- The pool's coinbase pays the pool; the pool owes you by PPLNS (`docs/POOL.md` §8). **Paying out is a
  manual step by the operator in the reference pool**; choose a pool operator you trust.
- To run a pool: `docs/POOL.md` §11.

## 5. Measured hash rates

**Machine:** a laptop with an AMD Ryzen 5 5600H (6 cores, 12 threads, SHA-NI), on AC power, Linux 7.1.5
(Kali), release build (`cargo build --release -p ltr-miner --features gpu`, optimised, thin LTO),
2026-12-06. Each figure is **one** run; laptop clocks and temperatures vary, so treat them as
indications, not specifications. Measured with `ltr-miner --bench 20` and `--gpu-bench 20` (an
unreachable target, so every nonce is hashed and none reported).

| Device | Driver | Hash rate | Command |
|---|---|---|---|
| CPU, 12 threads | – | 80.39 MH/s (6.69 MH/s per thread) | `--bench 20` |
| CPU, 1 thread | – | 9.09 MH/s | `--bench 20 --threads 1` |
| NVIDIA GeForce RTX 3050 Laptop GPU (GA107) | Mesa 26.1.6 NVK | 271.69 MH/s | `--gpu-bench 20` |
| AMD Radeon Graphics (Renoir, Vega iGPU) | Mesa 26.1.6 RADV | 135.02 MH/s | `--gpu-bench 20` |

- A first kernel (a 64-round loop over an indexed array) did 89.33 MH/s on the RTX 3050 and 35.89 MH/s
  on the Radeon; writing the rounds out as straight-line code gave the figures above.
- Not measured: CPU and GPUs mining at the same time (on a laptop they share one power and heat
  budget, so the sum of the rows is not to be expected); NVIDIA's proprietary driver; any other
  machine. The kernel has no device-specific tuning; faster kernels are likely possible.
- Correctness on that machine: `--gpu-verify 256` matched the CPU on 1,048,576 digests per GPU (and 64
  headers, 262,144 digests, in an earlier run), and the opt-in test
  `a_gpu_mines_blocks_that_the_node_accepts` mined 5 regtest blocks on the Radeon that an in-process node
  accepted.

The expected time to find a block is `floor(2^256 / (target + 1)) / hash rate` ([CHAIN-1]'s work
formula); `getblocktemplate` returns the current `target`. Difficulty moves with the network's total
hash rate ([DIFF-1]), so no time per block is given here.

## 6. Tests

- `cargo test -p ltr-miner`: the midstate hasher against the canonical block hash; the CPU search
  backend (exactly the nonces at or below the target, the target itself included); solo mining against
  an in-process regtest node, through the library and through the binary; the binary's `--pool` mode
  against a scripted pool (shares sent, refused address, wrong-network `--user`).
- `cargo test -p ltr-miner`: also, a scripted pool that drops the connection at `authorize` is
  reconnected to, and its refusal of the address (error 29) stops the miner.
- `cargo test -p ltr-miner --features gpu`: in addition, the kernel's WGSL passes naga's validator; a
  CPU model of the kernel's arithmetic (parameter layout, byte swaps of the nonce, the 64-bit carry)
  matches the CPU hasher on 200 random headers; the generated compression function's own text, run by
  a small evaluator in the test, matches `sha2` on 50 random blocks (and a swapped schedule word is
  caught); a dispatch with more hits than slots loses none. These need no GPU. The WGSL helper
  functions (`rotr`, `ssig0`, …) are checked only on a device, by the self-check and `--gpu-verify`.
- `cargo test -p ltr-miner --features gpu -- --ignored`: GPU solo mining against an in-process regtest
  node (needs a Vulkan device).
- `cargo test -p ltr-pool`: the pool, including `ltr-miner`'s pool mode mining through it
  (`docs/POOL.md` §12).
