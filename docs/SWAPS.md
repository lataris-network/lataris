# Swaps: LTR ↔ BTC, ETH, USDC and USDT

A swap trades LTR for BTC, ETH or a dollar token (USDC; USDT on the main network only), or the other way,
without anyone holding both sides. Both coins are locked to one
SHA-256 hash; revealing the secret to take one coin lets the other side take the other; if anything stops,
each side takes its own coins back after a timeout. The protocol is `docs/lips/draft-swaps.md`; this page is
how the code is laid out, how to run it, and what is tested.

Swaps run in the desktop and Android apps (the browser wallet only links to them). Main networks are refused
in code until a legal opinion is recorded in the build (`LTR_SWAP_LEGAL_OPINION_REF`).

## Pieces
| Where | What |
|---|---|
| `crates/ltr-swap/src/keys.rs`, `bip32.rs` | Swap keys from the 24 words: Bitcoin BIP84 account 7', Lataris `m/204'/coin'/4'/0'/n'`, secrets `m/206'/coin'/n'/j'` |
| `crates/ltr-swap/src/btc/` | Bitcoin: transactions, BIP143, low-S ECDSA (`k256`), the HTLC script, funding/claim/refund/CPFP, fee ladder, Esplora and `bitcoind` clients, the quorum and its proofs |
| `crates/ltr-swap/src/lataris/` | Lataris: the three-leaf tree, the [`LatarisChain`] trait, `node.rs` (the index of tree outputs over a `LatarisNode`, funds from a `LatarisWallet`: the apps' wallet, or the maker kit's one key; leaf spends finished as PSLTs), `sim.rs` (an in-memory double for unit tests) |
| `crates/ltr-swap/src/terms.rs`, `protocol.rs`, `client.rs` | Quotes and terms (canonical bytes, ML-DSA-65 signatures), the maker API, the HTTPS client |
| `crates/ltr-swap/src/timeouts.rs` | D1/M/D2/R, freshness, confirmations, the checks I1–I3 |
| `crates/ltr-swap/src/engine/` | The state machine for both roles, the refund watchdog, restore |
| `crates/ltr-swap/src/store.rs`, `record.rs` | Swap records, written durably before any broadcast: files, the wallet's database (`WalletStore`), or the kit's redb |
| `crates/ltr-wallet-api/src/swap/` | The apps' swaps (feature `swap`): the runtime (one engine per loaded wallet, keys by lock state, the stepping loop), the wallet glue, the swap methods (docs/WALLET.md, "Swaps") |
| `apps/wallet-web/src/pages/Swap*.tsx` | The swap screens of the desktop (and Android) app; the browser wallet only links to the apps |
| `crates/ltr-swap/src/makerlist.rs`, `contrib/makers/` | The signed maker list |
| `bins/ltr-maker/` | The maker kit (`docs/MAKER.md`) |
| `contracts/evm/` | `SwapLock`, the Ethereum lock (Solidity 0.8.28, Foundry tests, gas report, design notes) |
| `crates/ltr-swap/src/eth/` | Ethereum: keys (`m/44'/60'/7'/0/n`), EIP-1559 transactions, ABI, the contract's ids and events, the JSON-RPC quorum, the memo of Ethereum pairs, terms, the engine of Ethereum pairs (`EvmEngine`) and its restore |

## A swap, step by step
1. The app asks a maker for a quote (valid 60 s) and accepts it with `H` and its keys. The maker signs the
   terms with `T1 = MTP1 + D1` and `T2 = MTP2 + D2`. The app rebuilds both locks from the terms and stores
   them; nothing is locked yet.
2. The taker funds C1 with the memo beside the lock (I1 first). Selling BTC, the user sends BTC to the swap's
   deposit address from any wallet; the app then moves it into the HTLC and pre-signs the refund ladder.
3. After K confirmations of an exact match, the maker checks I2 and locks C2.
4. After K confirmations of the maker's lock, and only if I3 holds, the taker claims C2, revealing `x`.
5. The maker reads `x` (mempool or chain) and claims C1.

States (`record::State`): `accepted` → `locked` → `claiming` → `done`; `refund_pending` → `refunding` →
`refunded`; `abandoned` when nothing was or will be locked. Every transaction is stored before it is sent and
sent again after a restart, never rebuilt differently.

## When something goes wrong
| What | What happens |
|---|---|
| The maker never locks, or locks late or the wrong amount | The taker never reveals; it refunds at T1, or earlier through the joint leaf if the maker co-signs (`taker_abort`) |
| The taker is offline after the maker locks | Back before `T2 − R`: it claims. Later: it refunds at T1; the maker refunds at T2 |
| The maker is offline after the reveal | It claims C1 when back, before T1 (else its loss) |
| A chain stalls or a tip is stale | I1–I3 refuse; nothing is revealed; a stalled chain opens no refund |
| Sources disagree | No reveal, no lock; the swap shows "needs attention" |
| A Bitcoin refund is stuck | RBF to twice the fee every 2 blocks up to 20 % of the value, then a CPFP child; a locked wallet sends the top pre-signed rung |
| The device is wiped | `Engine::restore` rebuilds every swap from the words and the chains |

## In the apps
`ltr-walletd` (the desktop app's wallet service, and the Android app's in-process one) runs the taker's side
for its wallet: `--swap-esplora` (two or more) or `--swap-bitcoind` for Bitcoin, its own node for Lataris.
The desktop app gives the testnet's wallet service two Bitcoin signet Esplora servers by default
(`https://mempool.space/signet/api` and `https://blockstream.info/signet/api`, different operators); the user can
change them in Settings and restore the defaults (docs/DESKTOP.md, "Swaps"). Regtest and main have no default.
- **When a Bitcoin server is asked** (security review D, L4): only for an open swap (the records are the reason), when
  the user opens the Swap screen to quote or start one, or when they ask `restoreswaps` ("Look for swaps in the
  recovery words"). An unlock of a wallet with no swap records asks none, so a testnet user who never swaps sends no
  seed-derived deposit script to mempool.space or Blockstream. The one scan by itself is for a wallet *restored from its
  words* ([WAL-8]), once, after its first scan: the device it replaces may have had open swaps whose refunds only
  this wallet can send, which is the safety the restore design needs; a wallet made here from new words has none.
- The wallet funds its lock with a PSLT of its own (`Wallet::create_tree_funding_pslt`: the tree output and the
  memo), under the service's send lock, and records it as sent before the engine stores and broadcasts it.
  Claims and refunds pay a receive address of the wallet (Lataris) or, selling LTR, the Bitcoin address the
  user gave; Bitcoin refunds pay the swap's deposit address.
- Records are swap rows of `wallet.redb` ([WAL-13] kind 8; 6 and 7 are the browser vault's kinds): sealed
  with the rest of an encrypted database. They hold no secret, so when such a database seals at a lock the
  open swaps' records stay in memory (`Wallet::hold_swap_rows`, `WalletStore::hold_open_swaps`): those swaps
  claim, refund and bump their fees while it is locked, and their changes are written at the next unlock (a
  process that stops before then loses them; the chains keep what was sent, and the next unlock reads them
  again). Nothing new starts while locked. After a restart the records are sealed until the first unlock.
- While unlocked the engine holds every swap key; locked, only those of open swaps (`SwapKeys::retain`), so
  swaps finish while the wallet is locked; after a restart, none until the first unlock. A start or a quote
  waiting on a maker gives up at the lock (`SwapRuntime::revoke_keys`), so the engine holding the seed never
  outlives it by more than a moment.
- The swap screens (New swap, Your swaps, one swap) read `getswap`; the Swap tab shows where
  `getswapinfo.available` (the testnet and regtest; on main, once a legal opinion is recorded in the build).
- **Ethereum pairs** (ETH and USDC, desktop): `--swap-eth-rpc` (two or more JSON-RPC operators) and
  `--swap-eth-deployment` (the pinned `SwapLock`: chain id, address, code hash, USDC, first block). The runtime builds
  the engine of Ethereum pairs once the operators answer (chain id and code hash checked) and tries again every
  minute while they do not; each pair says why it waits (`no_ethereum_sources`, `no_ethereum_deployment`,
  `ethereum_unreachable`). Records are swap rows of the same database, tagged apart from the Bitcoin pairs'; keys
  follow the lock state the same way (`EthKeys::retain`). The claim pays the swap's own address; once the swap ends
  the engine sends what that address holds (the coins, a refund, unused gas) to the address the user gave at the
  start (`eth_address`). The desktop app's testnet defaults are two public Sepolia endpoints; no deployment is pinned
  yet, so the pairs show as not open until the owner deploys `SwapLock` (`contracts/evm/README.md`, "Deploying").
  Android still refuses swaps (no fee source).

## Ethereum pairs
The Ethereum leg is a lock in `SwapLock` (`contracts/evm/README.md`): a hashed-timelock vault with an
immutable allowlist (ETH, USDC, and USDT on main) and per-token caps. A lock's id is
`keccak256(abi.encode(chainid, contract, token, amount, recipient, refundTo, hashlock, timelock,
keccak256(memo)))`. Anyone may claim it with `x` (`sha256(x) = hashlock`; the claim pays the recipient) or
refund it once the block timestamp reaches `timelock` (the refund pays `refundTo`); a payment that fails is
credited and withdrawn later, so a revealed `x` never strands a claim.

- Timeouts, both directions: D1 7 h, M 4 h, D2 3 h, R 1 h; Ethereum's time is its latest block's timestamp.
- Taker selling LTR: its swap address must hold the claim's gas (estimate × 3) before it funds the Lataris
  lock; the app shows the address and the amount. Taker selling ETH or USDC: the amount and the gas are
  deposited to the swap address, which approves exactly (`approve(0)` first when an allowance is left) and
  locks with the memo.
- The memo of Ethereum pairs has version byte `0x02` (same keystream as the Bitcoin pairs' memo) and
  carries T1, T2, the Lataris sibling, the asset and the maker's address.
- The maker's API for these pairs is `/v1/evm/info`, `/v1/evm/quote`, `/v1/evm/accept` and
  `/v1/evm/swap/{id}`; quotes and terms have their own type bytes (`q`, `t`) and the same signatures.
- The swap index `n` is shared with the Bitcoin pairs (one counter for every chain).
- Main-network Ethereum swaps are refused without the recorded legal opinion; USDT exists only on the
  main network's list; the testnet's USDC is Circle's Sepolia token.
- The same protections as the Bitcoin pairs: one writer per swap (versioned records, a lock per swap); the taker
  refuses terms whose refund times lie more than D + 1 h past each chain's time, whose confirmations are not the
  networks' K, or whose `fund_by`/`lock_by` are late; fees are the median of the operators' base fee and tip, at most
  1,000 gwei per gas and a 100 gwei tip, and a lock of ETH (or, selling LTR for ETH, the claim it will need) waits
  while its gas would pass 10 % of the amount; nothing ends a swap on one operator's word (statuses identical on every
  answering operator, a nonce counts as used only when all show it, the next nonce is a median), and the tip must be
  one chain (the block two under the lowest tip identical everywhere, no tip older than it); a restore takes the
  largest matching lock and never reveals `x` for less than 0.01 ETH, 10 USDC or 600,000 LTR units; nothing is quoted,
  accepted or locked on Lataris before policy trees are active; the kit rate-limits the `/v1/evm` routes per client
  and takes one acceptance at a time across both books.

## Chain access
Bitcoin: the user's own `bitcoind` (`txindex=1`, `blockfilterindex=1`) alone, or at least two independent
Esplora servers checked against each other (tips within 2 blocks and 30 minutes; locks by Merkle proof and
header proof of work). Lataris: the local node.

Ethereum: at least two independent JSON-RPC operators. Every operator must be on the deployment's chain and
serve exactly the pinned runtime code. A lock counts when two operators show the identical `Locked` event,
its id rebuilds from its fields, its block is canonical on both and they agree on its status; decisions
read at the `finalized` block on main, 6 blocks deep on Sepolia (2 on a local chain), with the same block
hash on every operator. Tips may differ by at most 2 blocks and 30 minutes. Every claim is simulated on
every operator first. A transaction whose block is reorganised away is sent again; one whose nonce was
taken is built again from the contract's state (the contract makes lock, claim and refund idempotent); one
pending for 3 blocks is replaced at 1.25× its fees.

## Tests
```
scripts/heavy.sh cargo test -p ltr-swap --features sim   # unit tests and the engine against in-memory chains
scripts/heavy.sh cargo test -p ltr-maker                  # the kit
scripts/swap-e2e.sh                                       # end to end: bitcoind 32.1 regtest + latarisd regtest
scripts/swap-e2e.sh walletd_                              # the same through ltr-walletd's API (the apps' path)
scripts/swap-e2e-eth.sh                                   # end to end: anvil (Foundry 1.10.1) + latarisd regtest
(cd contracts/evm && forge test)                          # the contract: unit, fuzz and invariant tests
```
`scripts/swap-e2e.sh` needs the official Bitcoin Core release, checked against its `SHA256SUMS` and builder
signatures and kept outside the repository (`LTR_BITCOIND`, default
`~/Downloads/lataris-plans/tools/bitcoind`). `scripts/swap-e2e-eth.sh` needs Foundry 1.10.1, checked
against its published SHA-256 and kept outside the repository (`LTR_FOUNDRY`, default
`~/Downloads/lataris-plans/tools/foundry-1.10.1`); it runs swaps each way with ETH and with a test token
standing in for USDC, forced refunds on both sides, a lying operator, a reorganisation on anvil, and a
restore next to a copied lock with a bogus memo.

## Not yet
- The Android shell attaches the swap runtime to its in-process service (`Service::attach_swaps`), with
  Bitcoin sources of its own; the light client then serves the blocks the tree-output index reads.
- A `SwapLock` deployment on Sepolia (`contracts/evm/script/DeploySwapLock.s.sol`, run by the owner with a funded
  key) and its values in the app's configuration (`config::swaplock_deployment` in the desktop app, or a
  `--swap-eth-deployment` file); a manual pass with Circle's USDC.
- The engines of Bitcoin and Ethereum pairs are separate (`Engine`, `EvmEngine`); they share keys, the
  counter, the Lataris adapter and the checks I1–I3.
- SSHSIG verification of fetched maker lists comes with the release-signature code; until release keys exist,
  only the built-in list is used.
- A Python rescue script that derives every swap key from the words.
