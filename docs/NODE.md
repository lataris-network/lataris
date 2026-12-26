# Running a node

How to run `latarisd` and the programs around it, from a first regtest node to the options an operator of a
public node uses. The commands work in bash and zsh, from the root of the repository, after building
(`docs/build-linux.md`). The node's API is in `docs/RPC.md`; the rules behind each option are in
`docs/SPEC.md`, cited as [RULE-N].

## A first node on regtest
Regtest makes blocks on demand and needs no peers:

```sh
scripts/heavy.sh cargo build --bins
D=/tmp/ltr-regtest
target/debug/latarisd --network regtest --datadir "$D" &
ltcli() { target/debug/lataris-cli --network regtest --datadir "$D" --rpcwait 30 "$@"; }
ltcli getblockchaininfo
ltcli validateaddress <an rlt1... address>
ltcli stop
```

## Three nodes on one machine
Each with its own data directory and ports, in a line (2 → 1 → 0). Each `--addnode` keeps a connection open;
node 2 also finds node 0 through address gossip and connects to it.

```sh
ltnode() { local i=$1; shift; target/debug/latarisd --network regtest --datadir "/tmp/ltr-net/n$i" \
  --rpcport $((48000 + i)) --p2pport $((48100 + i)) "$@" & }
ltnode 0
ltnode 1 --addnode 127.0.0.1:48100
ltnode 2 --addnode 127.0.0.1:48101
n() { local i=$1; shift; target/debug/lataris-cli --network regtest --datadir "/tmp/ltr-net/n$i" --rpcport $((48000 + i)) --rpcwait 30 "$@"; }
n 1 generatetoaddress 5 <an rlt1... address>
n 2 getblockcount                                  # 5: synced over P2P
n 0 getpeerinfo
for i in 0 1 2; do n "$i" stop; done
```

## Peers
P2P listens on loopback by default (`--p2pbind` changes that). The other P2P flags are `--p2pport`,
`--nolisten`, `--connect` (only these peers), `--addnode`, `--maxconnections` (125), `--maxoutbound` (8
full-relay) and `--maxblockrelay` (2 block-relay-only, SPEC [P2P-18]). A node with few known peers asks DNS
seeds (`--dnsseed <host>`, `--noseeds`; SPEC [P2P-23]). The testnet's seeds are named in
`crates/ltr-p2p/src/seeds.rs`; main's list stays empty until independent operators run seeds. `--addnode` also
accepts a host name.

Connections are encrypted with the post-quantum v2 transport (ML-KEM-768 + X25519, SPEC [P2P-12]–[P2P-14]) and
fall back to plain v1 for peers without it; `--v2transport=false` speaks only v1. `getpeerinfo` shows each
connection's `transport_protocol_type` and `session_id`. To be sure a peer you rely on is that node, pin it:
`--addnode <ip:port>#<fingerprint>`, with the fingerprint its `getnetworkinfo` shows (`p2p_fingerprint`). The
connection is made only if the peer proves that identity (SPEC [P2P-16]).

`--asmap <file>` groups peers by autonomous system instead of /16 and /32 prefixes, from a prefix list with a
SHA-256 checksum that you supply (format in SPEC [P2P-28]; none ships with the node).

## Indexes, pruning and repair
- `--txindex` keeps an index of every confirmed transaction, so `getrawtransaction <txid>` finds any of them
  (`getindexinfo` shows its progress).
- `--blockfilterindex` keeps a compact filter of every block and serves them to light clients (SPEC [P2P-20],
  `getblockfilter`).
- `--prune <MiB>` deletes old block and undo files once they take more than that (at least 3072 on main and
  devnet; 0, the default, keeps everything). The last 2,880 blocks are always kept, the node checks every block
  as before, and peers are told it serves recent blocks only. A pruning node cannot use `--txindex` or
  `--blockfilterindex`, cannot serve old blocks (`getblock` and wallets rescanning from before the pruned height
  get an error), and cannot follow a reorganisation deeper than its kept blocks: it stops and says so (SPEC
  [CHAIN-5], [P2P-25]).
- A node that finds its storage damaged stops with "reindex needed"; start it once with `--reindex` (command
  line only) to rebuild the index and UTXO set from its block files, checking every block again (SPEC [CHAIN-7];
  refused on a pruning node, which must sync from peers instead).
- A node upgraded after the height from which its new release applies a rule checks its stored blocks from that
  height on again at its first start, and leaves a block that breaks the rule for a valid chain (SPEC [CHAIN-8]).
  Payments that were only on the chain it leaves are unconfirmed again; the wallet offers its own to the node
  again (docs/WALLET.md, "Chain following").
  A pruning node that no longer has those blocks does not start and says so: it must sync from peers. Make that
  first start an ordinary one: with `--reindex` it is refused if there is such a block, because the rebuilt chain
  has less work than the stored one, and the message says to start once without it. No network has such a height
  today.
- To check a node's whole UTXO set, compare `gettxoutsetinfo` with a node you trust at the same `bestblock`:
  `hash_serialized`, `txouts` and `total_amount` must be equal. Do this after a hardware problem, and once on a node
  that ever ran out of disk space or reported a disk error while it ran files from before 2026-12-24: a failed write
  could then leave wrong coins, and a start compares only the newest 6 blocks. If they differ, or if you have no other node
  to compare with, start it once with `--reindex` (with `--profile small`, on a node that never pruned, add
  `--prune=0`); a pruning node syncs again from an empty data directory.
  For the node of the desktop app, quit the app, run `latarisd --datadir <the app's data folder> --reindex` once
  (`docs/DESKTOP.md`, "Data folder"), stop it when it has caught up, and open the app again.

## UTXO snapshots
A new node can also start from a UTXO snapshot (SPEC [CHAIN-6]): `dumptxoutset <path>` writes one, and
`loadtxoutset <path>`, after the headers have synced, makes the chain above the snapshot usable at once while the
node checks every block below it from genesis in the background (`getchainstates` shows both). Only snapshots in
the release's table of trusted snapshots load, and that table is empty on every network for now. Until the
background check ends the node refuses `--txindex` and `--blockfilterindex`.

## Tor and I2P
- `--proxy 127.0.0.1:9050` makes every outbound connection through Tor (or another SOCKS5 proxy), one circuit
  per peer; the node then stops listening unless you add `--listen` (SPEC [P2P-21]). A listener opened with
  `--onionbind` or used with `--torcontrol` stays open on the loopback address. Clearnet peers are then
  reached through Tor exits, and no name is looked up. While nothing answers at that address, or something that is
  not such a proxy, the node reaches nobody and never connects directly: it says so once in the log
  (`no SOCKS5 proxy answers at …`), again when the proxy is back, and keeps trying.
- What Tor does not hide is in docs/THREAT_MODEL.md ("What Tor hides and what it does not"): in short, what you
  send, the times you are online, and that the peer behind an exit may be the exit itself.
- Onion and I2P peers work by name: `--addnode <name>.onion`, `--onion` and `--i2pproxy` for their proxies, and
  `--externalip <name>.onion` to advertise your own onion service, which you set up in Tor pointing at the P2P
  port (SPEC [P2P-22]), or better at `--onionbind 127.0.0.1:<port>`, a listener whose peers count as onion peers,
  kept apart from IP bans (SPEC [P2P-27]).
- `--onlynet onion` (repeatable: `ipv4`, `ipv6`, `onion`, `i2p`) dials only those networks: seeds, `--addnode`
  and automatic connections alike, and no DNS lookup without ipv4 or ipv6 (SPEC [P2P-26]). It does not close the
  clearnet listener.
- For a Tor-only node use `--tor-only`, which is `--onlynet onion` through Tor's SOCKS5 port (`--proxy`, else
  `--onion`, else 127.0.0.1:9050) with no clearnet listener, no DNS lookups, and a refusal to start with a
  clearnet `--addnode` or `--connect`; `--i2p-only` does the same on I2P (`--i2pproxy`, else 127.0.0.1:4447;
  SPEC [OPS-2]). Either is outbound only unless you add `--listen`, which listens on loopback only
  (`--p2pbind 127.0.0.1`, the default) for your onion service or I2P server tunnel to point at; with
  `--tor-only`, `--onionbind` works too. `--externalip` with no listener is refused.
- Your onion name is told only to onion and local peers, never to clearnet ones.
- `--torcontrol 127.0.0.1:9051` lets the node set up its onion service itself, through the control port of a
  Tor that is already running (SPEC [P2P-31]): nothing to add to `torrc` beyond `ControlPort 9051` and either
  `CookieAuthentication 1` (the node reads the cookie file Tor names, a regular file on this computer; give
  `--torcookiefile` if Tor runs in another container) or `HashedControlPassword` (give `--torpasswordfile <file>`, whose first line is the
  password, or `--torpassword`, which other users can read in the process list). Tor makes the service's key on
  first use; the node keeps it in `<datadir>/<network>/onion_v3_private_key` (readable by you only) and sends it
  back at every start, so the onion address stays the same. Back that file up to keep the address; anyone who
  copies it can run your onion service. The address is in the log (`onion service published`) and is advertised
  to onion peers. Without `--proxy` or `--onion` the node also takes Tor's SOCKS port from the control port.
  If Tor is not running the node runs on without the service, says so once in the log, and keeps trying, as it does
  when Tor takes the service and closes the connection again (after waits that grow to a minute); with
  `--tor-only` it does not start at all, so it never falls back to the clearnet. In the configuration file:
  `torcontrol = "127.0.0.1:9051"`, `torpasswordfile = "/etc/lataris/torpw"`.
- A `--tor-only` node needs a first peer to find the others: it looks up no DNS seed, and there are no onion
  seeds yet (SPEC [P2P-23]; the seed servers do not run onion services). Give it one or more onion nodes you know,
  from their operators, with `--addnode <name>.onion` (or `addnode = ["<name>.onion"]` in the configuration
  file); from the first peer on it learns other onion addresses by itself.
- The desktop app has a "Use Tor" setting for its own node, off by default (docs/DESKTOP.md, "Through Tor"). It is
  the `tor` entry of `settings.json`, which can say more than the screen:
  `{"tor": {"socks": "127.0.0.1:9050", "only": true, "control": "127.0.0.1:9051"}}` runs the node with `--proxy`,
  `--tor-only` when `only` is true, and `--torcontrol` when `control` is given. With `tor` set the app opens no
  clearnet listener, whatever "accept incoming connections" says: other nodes connect in only through an onion
  service, which needs `control`.

## The mempool and small machines
The mempool holds at most `--maxmempool 100` million vB (about 360 MiB of post-quantum transactions), accepts
nothing below `--minrelayfee 1` unit/vB and drops what has waited `--mempoolexpiry 336` hours (14 days; SPEC
[POL-1], [POL-7], [POL-11]). On a machine with 4–8 GB of memory (such as a Raspberry Pi 5), `--profile small`
lowers what you did not set yourself: 40 connections, a 50 MvB mempool, pruning to 4,096 MiB and a smaller
signature cache (SPEC [OPS-3]; `contrib/configs/pi5.toml`, measured figures in `docs/BENCHMARKS.md`).

## Health and configuration
`gethealth` answers "is this node all right?" in one call: chain, peers, disk, mempool, clock offset and a list
of warnings with stable codes (`docs/RPC.md`, SPEC [OPS-1]). For clock-skew tests a regtest node takes
`--mocktime-offset <seconds>` (refused on main and devnet; SPEC [OPS-4]).

Settings can also live in `~/.lataris/lataris.toml` (or `--conf <file>`), with the flag names as keys. A
`[regtest]`, `[devnet]` or `[main]` table applies to that network only, and the command line and the
environment win over the file:

```toml
maxconnections = 40
addnode = ["10.0.0.2", "10.0.0.3:47333"]

[regtest]
txindex = true
```

## A wallet on regtest
With the node of "A first node on regtest" running (`docs/WALLET.md` has the details):

```sh
target/debug/ltr-walletd --network regtest --datadir "$D" &
wcli() { target/debug/ltr-wallet-cli --network regtest --datadir "$D" call --rpcwait 30 "$@"; }
printf 'Wallet password: '; stty -echo; read -r PW; stty echo; echo   # kept out of argv and shell history
wcli createwallet - <<< "$PW"                     # prints the 24 words once
A=$(wcli getnewaddress)
ltcli generatetoaddress 101 "$A"
wcli getbalances
wcli unlock - 300 <<< "$PW"
wcli send "$(wcli getnewaddress)" 1.5
wcli listtransactions
wcli stop; ltcli stop; unset PW
```

`-` reads that parameter from standard input. Use a password with letters in it: one made only of digits is read
as a number.

## The web wallet
In the same shell as the wallet example:

```sh
scripts/heavy.sh pnpm --filter @ltr/wallet-web build
target/debug/ltr-walletd --network regtest --datadir "$D" --web-dir apps/wallet-web/dist &
target/debug/ltr-wallet-cli --network regtest --datadir "$D" weburl    # open this link
```

The link signs this browser in until `ltr-walletd` restarts; treat it like a password. See `docs/WALLET.md`,
"The web wallet".

## The explorer
With the regtest node running, in the same shell:

```sh
scripts/heavy.sh pnpm --filter @ltr/explorer-web build
target/debug/ltr-explorer --network regtest --datadir "$D" --web-dir apps/explorer-web/dist &
```

It follows the node over RPC, keeps its own index next to the node's data, and serves the web app and its API on
one origin: http://127.0.0.1:47535/ on regtest (47435 devnet, 47335 main). See `docs/EXPLORER.md`.

## The whole devnet in one command
```sh
devnet/up.sh --build    # 3 nodes, the miner, the explorer, two web wallets (alice and bob)
devnet/down.sh
```

It prints the explorer's address and both web wallets' sign-in links. `python3 -I devnet/devnet.py check` runs
the end-to-end check: a payment made in alice's web wallet in a browser, confirmed on all three nodes, then
through a reorganisation and a `kill -9`. Docker (`devnet/docker-compose.yml`), Prometheus metrics and the check:
`docs/DEVNET.md`.

## Mining on the devnet
The devnet has 30-second blocks and real difficulty (ASERT, SPEC [DIFF-1]); its genesis difficulty, about 2^16
RandomX-LTR hashes a block, is about one laptop mining in fast mode (1.7 kH/s on 12 threads, `docs/MINING.md`).
Fast mode needs about 2.1 GB of free memory; `--mode light` mines in 256 MB, about 8 times slower per thread.

```sh
scripts/heavy.sh cargo build --release --bins
D=/tmp/ltr-devnet
target/release/latarisd --network devnet --datadir "$D" --noseeds &   # a node of your own, apart from the testnet
target/release/ltr-miner --bench 20                    # hash rate, no node needed
target/release/ltr-miner --network devnet --datadir "$D" --address <a tlt1... address>
```

`ltr-miner` reads the node's cookie from `<datadir>/devnet/.cookie`; `--node-url` and
`--node-rpcuser`/`--node-rpcpassword` point it elsewhere. Ctrl-C stops it with a summary; `--blocks N` stops it
after N accepted blocks. To mine on the public testnet instead, leave out `--noseeds` (or join with
`scripts/join-testnet.sh`). Pools, modes and large pages: `docs/MINING.md`.
