# Running a swap maker

`ltr-maker` quotes LTR ↔ BTC swaps, and LTR ↔ ETH and USDC swaps (USDT on the main network only), over HTTPS and runs the maker's side of each swap (`docs/SWAPS.md`,
`docs/lips/draft-swaps.md`). Anyone can run one.

## What it needs
- `latarisd` on the same network (the policy-tree output must be active: regtest, or the public testnet after
  its activation height).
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
maker's seed): fund it with the ETH and USDC the maker trades, plus `evm_risk.eth_gas_reserve` for gas.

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
`quote_ttl` (at most 60 s), `fund_by` (at most 600 s) and `lock_by` (at most 1,800 s) set the deadlines in the
terms: takers refuse later ones. The timeouts are the protocol's (LTR → BTC: D1 12 h, M 6 h, D2 6 h, R 3 h; BTC → LTR: D1 12 h,
M 8 h, D2 4 h, R 1 h).

Rates: `rate_source = "fixed:<satoshis per LTR>"`, or `"file:<path>"` for a file your own price feed writes;
`spread_bps` and `tiers` set the spread.

## Ethereum pairs
```toml
[ethereum]
rpc = ["http://127.0.0.1:8545"]      # the maker's own node; several URLs must then agree
chain_id = 11155111                  # Sepolia with the Lataris testnet; 31337 with regtest
contract = "0x…"                     # the SwapLock deployment
code_hash = "0x…"                    # keccak256 of its runtime code
usdc = "0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"   # Circle's USDC on Sepolia
from_block = 0                       # the deployment's block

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
```
Amounts are strings because wei do not fit TOML's integers. Pairs selling USDT (`…_usdt…`) are accepted
only on the main network. The timeouts are D1 7 h, M 4 h, D2 3 h, R 1 h in both directions. The maker locks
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

## Main network
Refused in code until a legal opinion is recorded in the build.
