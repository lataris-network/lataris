# Mining together without a pool operator (test network)

Status: on the **test network and regtest only**; on the main network `ltr-miner` refuses `--p2pool`. The rules of the
share chain may still change, and the test network's share chain may begin again with them. How it works and why is in
[design/p2pool.md](design/p2pool.md); a pool with an operator is in [POOL.md](POOL.md).

## 1. What it is

Miners who work together find blocks more often than each of them alone, and share what the blocks pay. Here nobody
runs the pool: every miner runs a small node of the **share chain** beside their Lataris node.

- About every 10 seconds one of the miners finds a **share**, a block of the main chain whose proof of work is good
  enough for the pool but, most of the time, not for the main chain. It names the share before it, and so the shares
  make a chain.
- When a share is good enough for the main chain too, it is a block. Its coinbase pays the miners of the last 4,320
  shares (about 12 hours) **directly**, each in proportion to their shares. Nobody holds the money of others.
- Every node checks every share, the split included. A share that pays anybody wrongly is refused by all of them.

A block has room for 64 payees at most, and for 32 or 16 when the pool finds more than a quarter or more than half of the
main chain's blocks. When there are more miners, the smallest ones take part in a draw, fair over
time, instead of an output in every block (design, §6.4). What a miner gets depends on luck: the pool's, which finds
a block or does not, and their own shares in the window. Nothing here is a promise of pay.

## 2. Start

You need a Lataris node of the test network ([TESTNET.md](TESTNET.md)) that is in step, and an address of the test
network. The address is checked before anything starts.

```sh
latarisd --network testnet
ltr-miner --network testnet --p2pool --address <your tlt1… address> --p2pool-peer <host of another miner>
```

| Option | |
|---|---|
| `--p2pool` | mine in the pool without an operator |
| `--address` | where your part of every block goes |
| `--p2pool-peer HOST[:PORT]` | a node of the share chain to stay connected to; repeat it for more. All addresses of a name are tried in turn, and as long as the peer is not connected the name is looked up again every 30 s |
| `--p2pool-listen IP:PORT` | accept other nodes, for example `0.0.0.0:47460`; without it none are accepted |
| `--p2pool-dir DIR` | the directory of the share chain, one miner at a time; without it `<datadir>/<network>/p2pool` |
| `--shares N`, `--blocks N` | stop after N shares or blocks that were taken |

`--threads`, `--mode`, `--large-pages`, `--stats-secs` and the options for the node (`--datadir`, `--node-url`,
`--node-cookie`, `--node-rpcuser`) are those of solo mining ([MINING.md](MINING.md) §2). `--tag` does not go with it:
the coinbase carries the share's id.

The ports of the share network are 47460 on the test network and 47560 on regtest. There is no list of nodes in the
program: without `--p2pool-peer`, and before it has heard of others, a miner has a share chain of their own. Whatever its
options are, a miner that has had no connection to another node of the share chain for two minutes is warned in the log
and in `status.json`, at once when its last connection goes, and told when it is connected again. **Shares found alone are
lost** when the miner meets the pool again: the pool's chain is worth more, and takes the place of its own.

The node of the share chain talks to your own Lataris node through its RPC, with the role `mining`, and to the other
nodes of the share chain. Those see your IP address; the shares show the payout addresses, as blocks do.

## 3. What it needs

Measured on the machine of [MINING.md](MINING.md) §5, against a regtest node; a figure of one machine, not a promise.

| | Fast mode | Light mode |
|---|---|---|
| Memory while it mines | 2.1 GB, as solo mining: the share chain's node hashes with the miner's own dataset | 270 MB: one cache for both |
| For five minutes after the RandomX key changes (every 17 hours on the test network), and whenever shares under another key arrive | 2.6 GB: a cache for the other key | 550 MB |
| For the seconds in which the dataset is made | up to 2.9 GB | |
| Processor time to check one share | 5 to 7 ms | about 24 ms |

Other miners' shares come about every 10 seconds, so checking them takes less than 0.3 % of one core. The disk holds 5 to
16 MB of shares, and at most 64 MB more of blocks that your node refused.

**Until the first share:**

1. RandomX gets ready: 4 to 5 seconds in fast mode with 6 threads or more, half a second in light mode.
2. The miner fetches the share chain and checks every proof of work in it, about 13,000 of them, 15 ms each: three to four
   minutes, once.
3. It hears from its peers what they have: until three of them, in different networks, have answered, or two minutes have
   passed without news. If it is the first miner of all, these two minutes are all it waits for. A miner who was off for
   less than a day needs neither this nor step 2: it goes on from its files.
4. Then it is luck. A share takes 65,537 hashes on average, and more as soon as the pool has more than 6,554 hashes a
   second: 10 seconds of the whole pool's work. In a small pool that is 36 seconds at 1,800 hashes a second and 16 minutes
   at 70; in a pool of a million hashes a second, an hour and a half and 40 hours.

With `--mode auto`, as it is without the option, the miner takes fast mode when 3 GB of memory are free, and else light
mode, which is 8 to 15 times slower. It says so in the log and in `status.json`, and decides again each time the RandomX key
changes.

## 4. What it does by itself

Mining stops whenever a share would be worth nothing, and goes on by itself when that has passed. The log says
`not mining:` with the reason, once, and `mining` when it goes on.

| What happens | What the miner does |
|---|---|
| The Lataris node is off, restarts, or refuses the password | It stops mining within about a second and asks again every second |
| The Lataris node hangs: it takes questions and answers none | It stops mining after 20 seconds without an answer, and goes on when there is one |
| The node is one of another network | It does not mine, and says so |
| The node lacks blocks whose headers it has, or its best block is old (more than 20 block times), as after an hour away | It waits for as long as the node gets newer ones; after 2 minutes without a step it takes the node's best block for the last one there is |
| The node says that it is in its first download | It waits until the node is through |
| The network has found no block for more than a day, and your node was started since | The node waits for a newer block and gives no work until there is one. After two minutes the log says so. Somebody has to mine one block without `--p2pool` (`ltr-miner --network testnet --address … --blocks 1`, on a node that was not restarted if there is one); then every miner in the pool goes on by itself |
| The node has no connection to any other (not on regtest) | It waits |
| The pool's best share stands on a main block more than 10 above the node's: the node is behind, or that block is on a side branch with more blocks and less work | It waits until the node's chain is that near |
| No other node of the share chain is connected | It mines on, and warns after 2 minutes, or at once when the last one goes: what it finds alone is lost when it meets the pool again (§2) |
| It has just joined, has gone over to another share chain, or was away for more than about a day | It hears first what its peers have, usually for about 2 minutes and never for more than 30, so that it does not build beside the pool |
| It lost its peers and has found some again | It mines on without a pause, on its own chain until the pool's has come, which takes seconds. What it found meanwhile is lost (§2) |
| Another miner's share, a new main block or a new template | New work for every thread at once; what is found on the old one is handed in all the same, since it may count as an uncle |
| This computer's clock is more than 30 s off, ahead or behind, by the median of the peers it connected to | It mines on, and warns in the log and in `status.json`, with the size, the direction and how many peers say so; peers never stop it or set its clock. Set the clock: up to 60 s off nothing is lost; at 75 s a third of the shares count only as uncles, if at all; at 120 s three quarters and more are lost. Of a clock that is ahead, other nodes take the shares only when their time has come; with one that is behind, this node takes the others' too late |
| At the start this computer's clock is behind the times of the shares on the disk | It waits, and says by how much. Set the clock. If the shares are from while the clock was ahead and it is right now, the miner leaves them out after two minutes, once your node's newest block shows it, or if that block is more than an hour old and there is no other for two minutes |
| The disk is full or fails | It goes on from memory, says so and tries again every minute |
| A mining thread fails | As in solo mining: started again after a pause; after 8 failures in a row the miner ends with an error |

A share that is a block goes to your Lataris node first, before the share network hears of it; every other node of the
share chain that has the block hands it to its own node too.

**The end.** Ctrl-C, SIGTERM and, on Windows, the window's closing end it: what was found last is handed in (3 s at
most), the files are written (5 s at most), and the program ends, whatever still hangs. Shares are written every
second, so a miner that is killed or loses its power has lost a second of the chain at most, and gets that from its
peers.

## 5. How it stands

Every 30 seconds (`--stats-secs`) the log has a line like this one:

```text
1.75 kH/s, 12 shares, 1 block | pool: 1.20 MH/s, 10 peers, height 77000, a block expected every 59 min | yours: 12 of the last 4400 shares, 0.28 %, 0.14000028 LTR of the next block expected | found in the last hour: 9 shares, 2 uncles, 1 not counted
```

First what this run found: shares that your share-chain node took and blocks that your Lataris node took. Then the pool:
its hashes a second, worked out from the shares of the last hour, and how long it takes for a block at that rate **on
average**. Then your part of the last 4,320 shares and the uncles they name, and what that part of the next block is worth
**on average**. None of it is a promise: a block may come much sooner or later, by then the window holds other shares, and a
small part takes part in the draw of §1: most blocks pay it nothing, and one that does pays it more than its part.

Last, what has become of the shares that this run found in the last hour: shares of the pool's chain, uncles that it
names, and those that **do not count**, since the chain went on without them. One found in the last two minutes that may
still be named is left out. A few are lost to chance. When there are at least 20 and more than a quarter do not count, the log
warns: that comes from a time without the other miners, a slow connection to them, a clock that is off, or a Lataris node
that is behind.

For programs the same is in `status.json`, in the directory of the share chain. It is written anew every 5 seconds, in
one move, and once more at the end. If `time` is more than half a minute ago, the miner has ended without saying so, or
cannot write the file, which the log says.

| Field | |
|---|---|
| `version` | 1. It goes up when a field goes or changes its meaning; new ones may come at any time |
| `program`, `network`, `time` | who wrote it, `devnet` (the test network) or `regtest`, and when, in Unix seconds |
| `running` | `false` in the last one of a run |
| `mining`, `not_mining_because` | whether there is work, and if not, why, in words for people |
| `mode` | `fast` or `light`, or `null` until RandomX is prepared for the first time |
| `hashrate` | this miner's hashes a second in the last 5 seconds |
| `found` | of this run: `shares`; `shares_taken`, those your share-chain node took; `blocks`; `blocks_accepted`, those that became your Lataris node's newest block, also if it could be given one only later; `blocks_refused`, those it refused for good. The rest came second to another block |
| `pool` | `hashrate`, 0 while there are too few shares to say; `height` and `last_share_time` of the best share; `peers_outbound`, `peers_inbound`; `seconds_without_peers`, once there has been none for two minutes, else `null`; `expected_seconds_a_block`, on average at this rate, or `null`; `window`: how many `shares`, `uncles` and `blocks` the window holds |
| `own` | your `shares` and `uncles` in the window; `part_ppm`, your part of its work in millionths; `expected_units_of_next_block`, that part of what a block pays now, in units (100,000,000 are one LTR), or `null` while the miner has had no work yet; `found_in_last_hour`: `shares`, `uncles` and `not_counted`, as in the line |
| `node` | what your share-chain node counted since its start: `shares_accepted`, `shares_invalid`, `blocks_refused` (blocks of shares, by anybody, that your Lataris node refused for good), `blocks_without_share` (blocks on the main chain that name a share nobody showed) |
| `clock_off` | `null`, or how this computer's clock differs from the clocks of the peers it connected to, if by more than 30 s: `seconds`, `direction` (`ahead` or `behind`), `peers_saying_so` of `peers_asked` |
| `disk_error` | why the share chain cannot be written to the disk, or `null` |

## 6. Files

In the directory of the share chain: `shares.dat`, the shares of the last 36 hours (three windows); `shares.ahead`, that
file as it was before shares ahead of the clock were left out of it, if that ever happened; `headers.dat`,
main headers that peers gave; `past.dat`, what earlier share chains were worth; `peers.dat`, `anchors.dat` and
`bans.dat`, the other nodes; `refused/`, blocks of shares that your Lataris node refused, 64 MiB at most, which a
miner who joins may need; `status.json` (§5); `.lock`, held by the program that uses the directory. Your keys are not here and are not
needed: the miner knows an address only. Without the directory it fetches the chain again.

## 7. Tests

- `cargo test -p ltr-p2pool`: the rules of the share chain with their vectors (`testdata/p2pool/`, also checked by a
  second implementation, `scripts/vectors/p2pool_ref.py`), the network, the files, and the jobs.
- `cargo test -p ltr-miner --test p2pool`: the program against a regtest node in the test's process: what it refuses,
  mining and going on after a restart, a node that goes away and comes back, a signal, and two miners who pay each
  other.
- `python3 -I scripts/p2pool_rehearsal.py`: nodes and miners together on regtest, with delays, a split, restarts and kills,
  and every payout added up to the unit (`docs/TESTING.md`, "Pool rehearsal").
