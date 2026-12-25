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
maker's seed): fund it with the ETH and USDC the maker trades, plus `evm_risk.eth_gas_reserve` and the gas of its
claims and refunds ("Gas for claims and refunds" below), and send nothing from it with another wallet: a transaction
the kit does not know can hold up its next lock. A quote and an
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
- Back up `data_dir/swaps.redb` with the seed file, as often as swaps move: it holds the terms of the open swaps, and
  the seed alone does not bring them back. Every swap record is written to disk before its transactions are sent.
- **Before the kit is started with an older copy:**
  1. Let `bitcoind` and `latarisd` finish their synchronisation first (`getblockchaininfo`: `initialblockdownload` is
     false and `blocks` equals `headers`). A node that is still behind does not show the newest payments, and the kit
     can then take a lock that is there for one that was never made, and give the swap up. The same holds for every
     start on a new machine.
  2. Run `ltr-maker pause --config maker.toml`, then start the service. While it is paused the kit sends no first lock,
     and goes on claiming and refunding. This also covers a swap whose early abort was signed after the copy was made: no
     chain shows that signature.
  3. Stop the service, look at `ltr-maker swaps`, start it again. Run `ltr-maker resume` only when no swap is listed as
     `accepted` any more.
- An older copy does not know what the kit sent since it was made. So before the first lock of a swap, and before it
  gives up one that it has not locked, the kit looks at both sides' locks on the chains:
  - If anything was ever paid to its own lock's address, whoever paid it, or if the contract on Ethereum knows its lock,
    it locks nothing. If a server fails, disagrees or does not look back far enough, it neither locks nor gives up, and
    tries again. It does not notice a node of its own that is still catching up (above).
  - A swap that it will not lock ends at once if neither side's lock was ever paid. Otherwise the swap is **watched**
    (state `watching`): the kit claims the taker's lock as soon as `x` is shown, takes back after T2 what is unspent at
    its own, and ends the swap once the taker's lock is claimed, or after T1 when nothing is left on either side.
  - The log has one warning line when a swap goes into watching, with its id and the reason; `ltr-maker swaps` lists it.
    It counts towards the limits only while coins of the maker may be at risk in it. The kit looks at it every 5 minutes
    (every hour if the taker never paid) and, once T1 has passed, less and less often until it is settled.
- **What an older copy can still cost.** Use the newest copy there is, and look at `ltr-maker swaps` after it was put back.
  - A swap accepted after the copy was made is not in it, and the kit does nothing for it. An Ethereum lock of such a
    swap can be refunded after T2 from any account (the contract's `refund`, with the fields of the lock's `Locked`
    event; it pays the inventory address). A Bitcoin or Lataris lock cannot be refunded without the terms in its record,
    so never delete a damaged file.
  - A lock of the kit that no block and no mempool of its servers shows cannot be seen. If the network mines it only
    after T1, when the taker has its own coins back and the swap has ended, the taker can claim it and the kit does not
    take it back. Before the time to lock is over, the kit can lock a second time in such a swap. The same holds for a swap whose early abort the kit signed because it saw no lock of its own.
  - If the taker had claimed the kit's lock and taken its own back before the copy was put back, there is nothing left
    to claim.
  - A `bitcoind` looks back 4,032 blocks (about 28 days) for payments to an address. A Bitcoin lock of the kit that is
    older than that and still unspent is no longer seen: once the taker's lock is settled, the swap can end while that
    lock is open. Do not put back a copy that is weeks old without looking at its locks by hand.
- Anyone can pay a small amount to the address of a Bitcoin or Lataris lock before the kit locks; one Ethereum operator can
  show a lock that is not there. The kit then does not lock: that swap does not take place, nothing of the maker's is
  locked, and the taker has its coins back at T1. A made-up lock of the kit costs gas for its
  refund at that operator's own address at most ("Gas for claims and refunds").
- With an older copy put back, an Ethereum operator can also make up locks of the *taker* beside the real one. The kit then
  sends claims for them through the other operators too, which costs gas at their addresses (bounded by
  `gas_top_up_per_day`), and the claim of the real lock can be held up past T1. Use operators you trust when a copy is put
  back.
- An operator that shows locks which are not there can keep such swaps counted towards the limits, for all pairs, until it
  is taken out of `rpc`.
- `ltr-maker swaps --config maker.toml` lists the open swaps with their state, the last event and the notes of the last
  step. It changes nothing and shows no key. Stop the service first: it holds `swaps.redb`.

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
rpc = ["http://127.0.0.1:8545"]      # the maker's own node; several URLs (each of another host) must then agree
chain_id = 11155111                  # Sepolia with the Lataris testnet; 31337 with regtest
contract = "0x…"                     # the SwapLock deployment
code_hash = "0x…"                    # keccak256 of its runtime code
usdc = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"   # Circle's USDC on Sepolia
from_block = 7_123_456               # the deployment's block (required on Sepolia and main; logs are read from it in 1,000-block windows)
gas_fee_cap_gwei = 50                # optional: the fee per gas the claims and refunds are planned with (below)
gas_top_up_per_day = "100000000000000000"   # optional: the most wei one operator's address is sent in 24 hours (0.1 ETH)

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
eth_gas_reserve = "50000000000000000"    # stays at the inventory address for its own locks
quotes_per_min = 120                 # Ethereum-pair quotes per minute from all clients together (each reads the endpoints a few times)
quotes_per_client_per_min = 6        # of those, from one client (an IPv4 address or IPv6 /64), counted first
```
Amounts are strings because wei do not fit TOML's integers. Pairs selling USDT (`…_usdt…`) are accepted
only on the main network. The timeouts are D1 7 h, M 4 h, D2 3 h, R 1 h in both directions on the test networks,
longer on main (docs/SWAPS.md, "Deadlines and timeouts"). The maker locks
from its inventory address with an exact approval (and `approve(0)` first when an allowance is left), reads
`x` from the contract's `Claimed` event or the Lataris spend, and claims at once; its refunds are automatic.
Quotes are refused when the inventory address cannot cover the amount and the gas reserve. Two addresses in `rpc` with
the same host name are one operator, which cannot check itself: the kit then pauses its Ethereum pairs (no quote, no
acceptance, no new lock; `paused` in `/v1/evm/info`), logs an error with the host at the start, and goes on with the
swaps it has locked. It does the same if two host names give one address for the gas (below; one pair of names in two
thousand million does), and names both: use another server instead of one of them.

### Gas for claims and refunds
Claims and refunds do not go out from the inventory address but from one address per operator in `rpc`
(`m/44'/60'/7'/1/o` of the maker's seed; `o` comes from the operator's host name), so that no operator can hold up
what goes through another one (docs/lips/draft-swaps.md, "Chain reading"). What they pay out goes where the swap's
terms say; only gas lies at these addresses. The maker fills them from the inventory address by itself:
- **One swap** is planned with 180,000 gas at `gas_fee_cap_gwei`: 0.009 ETH at 50 gwei. Raise the cap if the
  network is dearer than that for long: a claim goes out at any base fee up to 1,000 gwei, but only as far as its
  address pays for it.
- **Quotes** for Ethereum pairs are given, and orders accepted, only while two operators' addresses (the only one's,
  with one node) hold that for every open swap and the new one. The least balance any operator shows counts.
- **A transfer** goes out when an address holds less than the open swaps and two more need (0.018 ETH with none
  open), and brings it to the open swaps and four more (0.036 ETH). What it holds, and whether an earlier transfer was
  mined, is what that operator itself answers: the others can neither ask for gas in its place nor stop it. One
  transfer to each address at a time, never while the maker still has to lock ETH or a token, never from ETH promised to a
  swap or from `eth_gas_reserve`. So with two operators the inventory address needs 0.072 ETH beside the reserve and
  what it trades before the first quote.
- **An open claim or refund** that its address cannot pay at today's fees comes first: that transfer goes out before a
  lock, and also from what is promised or reserved. A lock that cannot be paid then is not made; its swap ends without
  a loss.
- **At most `gas_top_up_per_day`** per address in any 24 hours, the tips of the transfers included: that is all an
  operator that lies or wastes the gas of its own address can move, and what it does not burn is still yours
  (`eth-gas --return`). It must cover four swaps; if the network can be dearer than the cap for a day, raise both. An
  address that gets no more is left out; with two operators, quotes stop until the day is over.
- Each transaction of the inventory address keeps its nonce for 10 minutes from a transfer, whatever an operator says.
  The one that is next is raised until it is mined. With an inventory address that holds little, a lying operator can
  so delay the gas of another one by about 10 minutes.
- With several honest operators the claim of each may be mined: the first pays out, each later one costs about
  30,000 gas for nothing.

The kit asks its operators in turn, for one open swap after another. One of several that answers slowly (2 minutes of
waiting within 10, beyond a second per answer; quotes and orders do not count) is not asked again until the 10 are over,
so it does not hold up the other swaps. Then the round starts with the swap at which it was left out: each has its turn.
In simulated rounds, with the only honest operator taking 3 seconds for each answer, a claim was mined after 20 minutes
at most with 10 other swaps open. With 24 it took up to 37 minutes, and up to an hour when another operator held back its
answers. With 12 seconds for each answer and 24 other swaps it took over 4 hours, which can be too late; with 24 seconds or
more no claim was mined. Choose operators that answer within a second.

`ltr-maker eth-gas --config maker.toml` lists each operator with its address, derivation path and balance (stop the
service first: it holds `swaps.redb`); also operators no longer configured, as long as `swaps.redb` knows a transfer
to them. With `--return` it sends what the addresses hold back to the inventory address, only while no swap is open.
The service logs each transfer, and while quotes wait for gas a warning per minute with each address and what it holds.

### Changing `rpc` while swaps are open
The address of an operator comes from its host name. A new name, also of the same provider, has a new and empty
address; the gas at the old one stays there.
- **Add before you remove.** Add the new host, restart, and wait for the logged transfer to its address and for quotes
  to go on. Then take the old host out and restart again. The other way round an open claim waits for its gas; the
  kit sends that first, before new locks.
- Keep at least one host in `rpc` that you trust through the whole change: claims and refunds go out through the
  hosts that are configured, and need one that is honest.
- What was sent through the old host stays valid, and its transactions may still be mined.
- The gas at the old address comes back with `eth-gas --return`, once no swap is open.
- `rpc` takes one host (your own node, whose answers are believed) or several that must agree. Going from several to one
  while swaps are open means trusting that one for them too.

The demo maker's Ethereum side runs only on Sepolia (chain id 11155111) or a local chain (31337), with
Circle's USDC and no USDT; no flag overrides it.

## The kill switch
`ltr-maker pause` (or creating the `kill_switch` file) stops quotes and new locks at once. Swaps already
locked finish or refund; one that the taker has paid and the kit has not locked is only watched from then on ("Keys and
backups"), also after `resume`. `ltr-maker resume` removes the file.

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
