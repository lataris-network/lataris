# SwapLock

The Ethereum side of Lataris atomic swaps (LIP draft `docs/lips/draft-swaps.md`, Ethereum revision;
design §7). One contract, `src/SwapLock.sol`: a hashed time-locked vault for ETH and up to three
allowlisted ERC-20 tokens (USDC on the testnet; USDC and USDT on the main network).

## What it does
- `lock(token, amount, recipient, refundTo, hashlock, timelock, memo)` holds `amount` for
  `recipient` under `hashlock = sha256(preimage)`. The lock's id is
  `keccak256(abi.encode(chainid, this, token, amount, recipient, refundTo, hashlock, timelock, keccak256(memo)))`;
  storage keeps only `status[id]`. The memo (at most 128 bytes) is emitted in `Locked` and nowhere stored.
- `claim(…, memoHash, preimage)`: anyone; pays the recipient once `sha256(preimage) == hashlock`.
- `refund(…)`: anyone, from `block.timestamp >= timelock`; pays `refundTo`.
- `release(…)`: the recipient only, any time; pays `refundTo` (gives up the claim early).
- `withdraw(token, to)`: what a failed payment left owed to the caller, to any address.

Every call that ends a lock passes its fields back; the contract recomputes the id. A claim is
possible until the lock is refunded, also after the timelock (the protocol's own margins decide who
should act when).

**Limits fixed at deployment (immutables, so the runtime code hash pins them):** the allowlist
(`address(0)` is ETH), a per-lock cap and a total cap per token. Timelocks between now + 1 hour and
now + 30 days. No owner, no upgrade, no fee, no pause.

**Payments are pushes with a gas cap** (ETH: 50,000 gas, no return data copied; tokens: a
`transfer` call with 100,000 gas, at most 32 return bytes copied, success as in OpenZeppelin's
`SafeERC20`). A failed push credits `owed[to][token]` and emits `Credited`, so a revealed preimage
never strands coins behind a recipient that refuses ETH, burns gas or is blacklisted. If a push
fails and less than `cap / 63` gas is left, the call reverts (`InsufficientGas`): the caller starved
the payment (EIP-150 forwards at most 63/64), and that must not turn a payable recipient into one
that has to withdraw.

**Token locks** use `safeTransferFrom` and compare the contract's balance before and after: a token
that moves another amount (fee-on-transfer, rebasing) is refused (`FeeOnTransfer`). USDT's missing
return values are handled by `SafeERC20`. Wallets approve exactly the amount and set the allowance
to 0 first when it is not 0 (USDT refuses a nonzero-to-nonzero `approve`).

## Building and testing
Foundry 1.10.1, solc 0.8.28, both pinned (`foundry.toml`); Foundry lives outside the repository
(`~/Downloads/lataris-plans/tools/foundry-1.10.1/`, its release checksum recorded there).
```
cd contracts/evm
forge build
forge test                # unit, fuzz (1,000 runs each), invariants (256 runs × depth 64)
forge snapshot --check    # the gas snapshot in .gas-snapshot
scripts/check-vendor.sh   # the vendored libraries equal their releases
```
From the repository root, run these through `scripts/heavy.sh`.

The settings that change the runtime code, and so the code hash wallets pin, are
`solc_version = "0.8.28"`, `evm_version = "cancun"`, `optimizer = true`, `optimizer_runs = 200`,
`via_ir = false`, `bytecode_hash = "none"`, `cbor_metadata = false`, plus the constructor's
allowlist and caps (immutables are part of the runtime code).

`lib/` holds OpenZeppelin Contracts v5.7.0 (only the files `SafeERC20` and `ReentrancyGuard` need)
and forge-std v1.17.0 (tests only), unchanged, with their release hashes in each `VENDORED.md`.

## Tests
- `test/SwapLock.t.sol`: every refusal of `lock` (allowlist, zero amount or address, memo of 129
  bytes, timelock bounds, per-lock and total caps, duplicate id, wrong `msg.value`, value with a
  token, fee-on-transfer, no allowance); claim, refund and release paths and their refusals; pushes
  to a reverting recipient, a gas burner, a blacklisted address, a token returning `false`, a token
  burning gas, a token returning a 20 kB payload; withdrawals elsewhere; an issuer freezing the
  contract; a starved push reverting instead of crediting; re-entry from a recipient into `claim`
  and `withdraw`; USDT's quirks; memo front-running (another memo is another id; an identical copy
  makes the taker's lock revert as a duplicate and refunds to the taker).
- `test/SwapLockFuzz.t.sol`: the id binds every field, the memo and the chain; a wrong memo hash
  finds no lock; only the preimage claims; no refund before the timelock; the timelock bounds; caps
  and exact payouts.
- `test/SwapLockInvariant.t.sol`: a handler drives locks, claims (right and wrong preimages),
  refunds, releases, withdrawals and time over ETH and a token, with recipients that refuse
  payment. Invariants: the contract's balance of each token equals `locked` plus everything `owed`
  (nothing stuck, nothing missing); `locked` stays within the total cap; each id ends once
  (claimed XOR refunded) and a final status never changes; no refund before its timelock; no
  release but by the recipient; no claim without the preimage.

## Deploying
`script/DeploySwapLock.s.sol` deploys the contract on Sepolia or the main network and prints what the
maker kit's `[ethereum]` section and the wallet's deployment file pin: `chain_id`, `contract`,
`code_hash` (`keccak256` of the runtime code) and `from_block`. The allowlist is fixed per network
(Sepolia: ETH and Circle's USDC; main: ETH, Circle's USDC and Tether's USDT). Sepolia has small default
caps (1 ETH per lock, 10 ETH in all; 1,000 USDC per lock, 10,000 in all); the main network has no
defaults, and every `SWAPLOCK_*_PER_LOCK` / `SWAPLOCK_*_TOTAL` must be set (base units). The key is
given to forge, never written in the script or the repository:
```
cd contracts/evm
forge script script/DeploySwapLock.s.sol --rpc-url <Sepolia JSON-RPC URL> --account <keystore name> --broadcast
```
(`--ledger` for a hardware wallet; `cast wallet import` makes a keystore.) The deploying address needs
a little ETH for gas and holds no power over the contract afterwards (no owner). Then:
1. Check the deployment from two independent operators: `cast code <contract> --rpc-url <url>` piped to
   `cast keccak` must give the printed `code_hash` on both.
2. Put the printed values into the maker kit's `[ethereum]` section (`docs/MAKER.md`) and the wallet's
   Ethereum deployment setting (`docs/SWAPS.md`, "In the apps"). Until a deployment is configured, the
   wallet shows the Ethereum pairs as unavailable.

`test/DeploySwapLock.t.sol` runs the script against Sepolia's chain id and checks the main network's
refusal without caps.

## Gas
`forge test --gas-report --match-contract SwapLockTest` (Foundry 1.10.1, the settings above), gas per
call. The unit suite includes refused calls (the minimums) and payments to recipients and tokens that
refuse or burn gas (the maximums: a capped push that fails and is credited); `.gas-snapshot` holds each
test's total.

| Function | Min | Median | Max | Calls |
|---|---:|---:|---:|---:|
| `lock` | 29,272 | 79,686 | 125,498 | 106 |
| `claim` | 32,348 | 92,000 | 170,274 | 73 |
| `refund` | 31,884 | 48,436 | 127,544 | 11 |
| `release` | 31,913 | 31,913 | 50,906 | 3 |
| `withdraw` | 26,998 | 48,907 | 72,442 | 8 |
| `lockId` (view) | 1,112 | 1,112 | 1,112 | 5 |
| `caps` (view) | 539 | 632 | 725 | 9 |

Deployment: 1,236,047 gas, 7,245 bytes of runtime code. The wallet's gas figures before a call can be
simulated (`crates/ltr-swap/src/eth/contract.rs`) stay above these maximums: lock 120,000 (ETH) and
160,000 (token), claim 180,000, refund 160,000; every real call is simulated on each JSON-RPC operator
first and sent with that estimate plus 30 %.

## Design notes
**Trust assumptions.** USDC and USDT are upgradeable and their issuers can freeze addresses,
including this contract. A freeze or a malicious upgrade can strand or take what the contract holds
of that token; the per-token caps bound how much that is, and only a new deployment (pinned in a
signed manifest) raises them. ETH has no such issuer. The contract trusts nothing else: no owner,
no oracle, no external call except the token's own `transferFrom`/`transfer`/`balanceOf` and the
payment to the recipient or `refundTo`.

**Where to look first.**
1. `_push`: the gas caps, the inline-assembly calls (no return data copied for ETH, at most 32
   bytes for tokens), the success rule for tokens, and the `gasleft() < cap / 63` check that tells
   a starved call from a refusing recipient.
2. `lock`'s balance-delta check and the `nonReentrant` guard around a token `transferFrom` that
   runs after the effects (an ERC-777-like token could call back; the guard and the effects-first
   order are what stop it).
3. The id: `abi.encode` of nine words, the memo by its hash; a third party copying a lock exactly
   gives its coins to the same `refundTo` (the original reverts as a duplicate, which the wallet
   treats as its own lock).
4. `claim` stays possible after the timelock until someone refunds; the protocol's margins (the
   taker reveals only with R = 1 h left; refunds open D1 = 7 h and D2 = 3 h after the terms) rely
   on that ordering, not on the contract.
5. `withdraw` sends ETH with all gas and no gas cap (the owner chooses `to`), after zeroing
   `owed` and under the guard.
6. Allowlist immutables: unused slots compare against `address(0)` but are skipped by `COUNT`, so
   ETH is allowed only when it is listed.

Static analysis: Slither was not available on the build machine and has not been run yet.
