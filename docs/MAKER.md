# Running a swap maker

`ltr-maker` quotes LTR ↔ BTC swaps, and LTR ↔ ETH and USDC swaps (USDT on the main network only), over HTTPS and runs the maker's side of each swap (`docs/SWAPS.md`,
`docs/lips/draft-swaps.md`). Anyone can run one.

## What it needs
- `latarisd` on the same network (the policy-tree output is active from genesis on every network).
- `bitcoind` with `txindex=1` and `blockfilterindex=1`, and a wallet holding the BTC the maker trades plus a
  fee reserve (`risk.btc_fee_reserve`).
- For Ethereum pairs: an Ethereum node (or several operators) on the deployment's chain, the pinned
  `SwapLock` deployment (address and runtime code hash), and ETH and USDC at the maker's inventory address.
- Caddy (or any TLS proxy) in front of `listen`, which stays on localhost; set `behind_proxy = true`.

## Setting up
```
ltr-maker example > maker.toml          # edit it
ltr-maker init --config maker.toml      # a fresh seed, sealed with the password in passphrase_file
ltr-maker identity --config maker.toml  # key_hash for contrib/makers/<net>.json
ltr-maker run --config maker.toml
```
Fund the LTR wallet (the seed's first receive address) and the `bitcoind` wallet. For Ethereum pairs,
`ltr-maker eth-address --config maker.toml` prints the inventory address (`m/44'/60'/7'/0/0` of the
maker's seed): fund it with the ETH and USDC the maker trades, plus `evm_risk.eth_gas_reserve` for gas. A quote and an
acceptance count what accepted swaps still have to lock against it, so the same coins are never promised twice; the
acceptance reads the chains before it takes the kit's one acceptance lock (review E, L4).

## Keys and backups
- Use a fresh seed that is used nowhere else. The seed file is sealed like a wallet file ([WAL-3]), mode 0600,
  owned by a dedicated system user.
- Give the password through a systemd credential or an owner-only file outside any repository
  (`passphrase_file`).
- Keep only what the maker trades: `risk.max_locked_btc` and `risk.max_locked_ltr` bound what is locked at
  once.
- Never run a maker on a host that holds release-signing keys. Rotate the seed on any doubt.
- Back up `data_dir/swaps.redb` (the signed terms of open swaps) with the seed file. Every swap record is
  written to disk before its transactions are sent.

## Limits
`[risk]` caps open swaps, swaps accepted but not yet locked, what is locked per asset, what is given per day,
and requests per client per minute on every route (a client is an IPv4 address or an IPv6 /64; behind the
proxy, the address the proxy appended last to `X-Forwarded-For`, believed only from a peer on this machine);
`quote_ttl` (at most 60 s). The deadlines and timeouts in the terms are the protocol's, per network and direction
(docs/SWAPS.md, "Deadlines and timeouts"; on main the maker waits up to about 4 hours for the taker's lock to be
confirmed, and the refund times are later by the same amount). `fund_by` and `lock_by` are optional limits of the
maker's own: terms take the lesser of `fund_by` and the protocol's time to fund, then the protocol's wait for K
confirmations; a `lock_by` too short for that is refused at start, naming the pair and what it needs (on main
15,000 s, or 21,600 s for a maker that also sells LTR for BTC with the full 2 hours to fund). Leave both unset to use
the protocol's. `max_reserved_per_client` (default 1) caps the orders one client (as above) may hold accepted and
unpaid, checked in the same lock as the acceptance; the clients of one IPv6 /48 together may hold at most half of
`max_reserved` that way (or one client's share, if that is more), and make at most four times one client's requests
per minute; the maker notes each swap's client in `swaps.redb`. An order with
no lock of the taker for the agreed amount visible anywhere, mempool included, 15 minutes after `fund_by` is dropped (a source that cannot
be read drops nothing), so unpaid orders free the maker's reservation long before `lock_by`.

The API takes 256 connections at once (more wait), closes one that is idle for 3 minutes, and refuses a request
whose body is larger than 256 KiB (413) or not complete 10 s after its headers (408). An acceptance that a limit
refuses takes no key index and no address.

Rates: `rate_source = "fixed:<satoshis per LTR>"`, or `"file:<path>"` for a file your own price feed writes;
`spread_bps` and `tiers` set the spread. A `file:` rate counts only while the file's modification time is at most
`rate_max_age` seconds old (top level, default 120): an older file, one dated more than 30 seconds in the future, or
one whose time cannot be read means no quotes, so a feed that stops never leaves the maker trading at an old price.
The feed should write the file (atomically, by renaming a new one into place) well within that age, also when the
price has not moved.

## Ethereum pairs
```toml
[ethereum]
rpc = ["http://127.0.0.1:8545"]      # the maker's own node; several URLs must then agree
chain_id = 11155111                  # Sepolia with the Lataris testnet; 31337 with regtest
contract = "0x…"                     # the SwapLock deployment
code_hash = "0x…"                    # keccak256 of its runtime code
usdc = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"   # Circle's USDC on Sepolia
from_block = 7_123_456               # the deployment's block (required on Sepolia and main; logs are read from it in 1,000-block windows)

[evm_pair.sell_ltr_for_eth]          # also sell_eth_for_ltr, sell_ltr_for_usdc, sell_usdc_for_ltr
rate_source = "fixed:1000000000000000"   # base units of the asset per LTR (wei; USDC millionths)
spread_bps = 100
min = "100000000"                    # of what the taker locks, a decimal string
max = "10000000000"

[evm_risk]                           # base units, decimal strings
max_locked_eth = "2000000000000000000"
max_locked_usdc = "10000000000"
daily_cap_eth = "5000000000000000000"
daily_cap_usdc = "50000000000"
eth_gas_reserve = "50000000000000000"
quotes_per_min = 120                 # Ethereum-pair quotes per minute from all clients together (each reads the endpoints a few times)
quotes_per_client_per_min = 6        # of those, from one client (an IPv4 address or IPv6 /64), counted first
```
Amounts are strings because wei do not fit TOML's integers. Pairs selling USDT (`…_usdt…`) are accepted
only on the main network. The timeouts are D1 7 h, M 4 h, D2 3 h, R 1 h in both directions on the test networks,
longer on main (docs/SWAPS.md, "Deadlines and timeouts"). The maker locks
from its inventory address with an exact approval (and `approve(0)` first when an allowance is left), reads
`x` from the contract's `Claimed` event or the Lataris spend, and claims at once; its refunds are automatic.
Quotes are refused when the inventory address cannot cover the amount and the gas reserve.

The demo maker's Ethereum side runs only on Sepolia (chain id 11155111) or a local chain (31337), with
Circle's USDC and no USDT; no flag overrides it.

## The kill switch
`ltr-maker pause` (or creating the `kill_switch` file) stops quotes and new locks at once. Swaps already
locked finish or refund. `ltr-maker resume` removes the file.

## The demo maker
With `demo = true` the kit refuses to start unless the Lataris genesis is the testnet's or regtest's and
`bitcoind` reports `signet` or `regtest`. No flag overrides it. Its coins are testnet coins, topped up from
faucets.

## Deploying the demo maker (the testnet)
The deploy kit runs the demo maker on the testnet (`contrib/deploy/README.md`, "The owner's runbook", steps 9 and 10):
the role `maker` of `contrib/deploy/site.testnet.env`, at `testnet-maker.<domain>`, and nowhere else: the kit refuses it
on main, and `demo = true` makes `ltr-maker` refuse to start on main's chains whatever the settings say.
- **What runs.** `lataris-maker.service` (`ltr-maker`, on loopback behind Caddy), a Bitcoin Core on **signet** of its own
  (`lataris-bitcoind.service`; `txindex=1`, `blockfilterindex=1`, wallet `maker`; the maker needs its own node because its wallet
  funds each swap's Bitcoin lock), and the testnet's node. `provision.sh` installs Bitcoin Core from `MAKER_BITCOIND_URL` and
  refuses a file that does not have the SHA-256 in `MAKER_BITCOIND_SHA256`; the owner reads that digest from the release's
  `SHA256SUMS` after checking it against Bitcoin Core's builder signatures. Each node has the maker its own RPC user (the
  Lataris node's role is `wallet`; the Bitcoin node's is an `rpcauth` line); the passwords are root-only files that systemd
  hands to the unit.
- **The Ethereum side** is Sepolia, through at least two independent public operators that must agree, and only once
  SwapLock is deployed and its address is in `MAKER_SWAPLOCK_ADDRESS` (contracts/evm/README.md, "Deploying"; the release pins
  the same address and block in `crates/ltr-swap/src/eth/release.rs`). Until then the maker trades Bitcoin pairs only.
- **The inventory words.** `provision.sh` makes the maker's seed with `ltr-maker init --words-file`: the sealed seed file is the
  maker's; the 24 words go to `/root/lataris-testnet-maker-recovery.json` (root-only, written once, never overwritten). The
  owner takes them offline with `lataris-take-faucet-words <that file>` in an interactive session (the same tool as the
  faucet's: it shows them once and shreds the file when `SHRED` is typed), exactly as for the faucet's wallet. The words
  derive the maker's Lataris, Bitcoin and Ethereum keys; fund the three addresses (`ltr-maker eth-address` prints Ethereum's).
- **Backups.** `lataris-snapshot` archives `/var/lib/lataris-maker` (the sealed seed and the signed swap records),
  encrypted to the backup key, with the faucet's wallet and the pool's ledger.

## The maker list
`contrib/makers/<net>.json` lists the makers a wallet offers (`crates/ltr-swap/src/makerlist.rs`). The wallets read the list
**built into their release**; a list fetched from elsewhere counts only if every release key signed it (namespace
`lataris-makers`), and no wallet fetches one yet. The owner's steps for the demo maker:
1. After provisioning, read `/root/lataris-testnet-maker-entry.json` on the maker's machine. It is the entry: name, URL
   (`https://testnet-maker.<domain>`), the identity key's hash (`ltr-maker identity`) and its two Bitcoin pairs.
2. Put it in `contrib/makers/devnet.json`, under `"makers"`, and commit. Check: `cargo test -p ltr-swap makerlist` (a
   malformed entry fails the list's parse).
3. Release it (docs/RELEASE.md): the next release carries the entry.
4. For a signed list served as a file (when wallets fetch one), each release key signs the exact bytes, as for the release's
   files:
   ```sh
   ssh-keygen -Y sign -f ~/.ssh/lataris-release -n lataris-makers contrib/makers/devnet.json
   mv contrib/makers/devnet.json.sig "contrib/makers/devnet.json.$name.sig"
   ```
   and `ssh-keygen -Y verify` with the allowed-signers line of `contrib/release-signers` checks it. The list expires
   (`expires`): issue a new one before then.
Changing the maker's seed changes its identity: remove the old entry in the same release.

## Main network
New swaps are closed on main for now: the kit starts there, but refuses every quote and acceptance, for the
Bitcoin and the Ethereum pairs alike (no setting opens it), while swaps that exist finish or refund; what must hold
first is in docs/lips/draft-swaps.md ("Before swaps open on main"). Once open, it runs on main as on the testnet:
a main-network `latarisd`, a `bitcoind` on Bitcoin's main network and, for the Ethereum pairs, the main network's
`SwapLock` deployment. The demo mode stays testnet-only (above). A
release lists main's makers in `contrib/makers/main.json` (empty today). The deploy kit does not run a maker on main.
