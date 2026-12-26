# Swaps: LTR ↔ BTC, ETH, USDC and USDT

A swap trades LTR for BTC, ETH or a dollar token (USDC; USDT on the main network only), or the other way,
without anyone holding both sides. Both coins are locked to one
SHA-256 hash; revealing the secret to take one coin lets the other side take the other; if anything stops,
each side takes its own coins back after a timeout. The protocol is `docs/lips/draft-swaps.md`; this page is
how the code is laid out, how to run it, and what is tested.

Swaps run in the desktop and Android apps (the browser wallet only links to them), on the testnet. **On the main
network new swaps are closed** (`ltr_swap::engine::check_main_open`): the maker refuses to quote or accept, the
taker refuses before it asks a maker to accept, an accepted swap not yet funded is abandoned, and `getswapinfo`
shows every pair with the reason `not_active`. Restores, claims, refunds and `sweepswapdeposit` of swaps that exist
go on. What must hold before main opens is in docs/lips/draft-swaps.md ("Before swaps open on main"). The
build-time gate that refused main until a legal opinion was recorded (`LTR_SWAP_LEGAL_OPINION_REF`) is removed;
main pairs with Bitcoin's and Ethereum's main
networks; the desktop app starts there with three Bitcoin Esplora APIs (mempool.space, Blockstream and Emzy's) and three
Ethereum JSON-RPC operators (Allnodes' PublicNode, Tenderly and dRPC), and the Ethereum pairs stay closed until a
`SwapLock` deployment exists for main (`crates/ltr-swap/src/eth/release.rs` has no main pin yet), exactly as on the
testnet (docs/DESKTOP.md, "Swaps").

## Pieces
| Where | What |
|---|---|
| `crates/ltr-swap/src/keys.rs`, `bip32.rs` | Swap keys from the 24 words: Bitcoin BIP84 account 7', Lataris `m/204'/coin'/4'/0'/n'`, secrets `m/206'/coin'/n'/j'` (one `j` for Bitcoin pairs, another for Ethereum pairs, so that the same `n` on both never gives one `x`) |
| `crates/ltr-swap/src/btc/` | Bitcoin: transactions, BIP143, low-S ECDSA (`k256`), the HTLC script, funding/claim/refund/CPFP, fee ladder, Esplora and `bitcoind` clients, the quorum and its proofs |
| `crates/ltr-swap/src/lataris/` | Lataris: the three-leaf tree, the [`LatarisChain`] trait, `node.rs` (the index of tree outputs over a `LatarisNode`, funds from a `LatarisWallet`: the apps' wallet, or the maker kit's one key; leaf spends finished as PSLTs), `bump.rs` (fee bumping of the Lataris side, below), `sim.rs` (an in-memory double for unit tests, with a relay floor, a miners' floor, replacement by fee and a lock's child) |
| `crates/ltr-swap/src/terms.rs`, `protocol.rs`, `client.rs` | Quotes and terms (canonical bytes, ML-DSA-65 signatures), the maker API, the HTTPS client |
| `crates/ltr-swap/src/timeouts.rs` | D1/M/D2/R, freshness, confirmations, the checks I1–I3 |
| `crates/ltr-swap/src/engine/` | The state machine for both roles, the refund watchdog, restore |
| `crates/ltr-swap/src/store.rs`, `record.rs` | Swap records, written durably before any broadcast: files, the wallet's database (`WalletStore`), or the kit's redb |
| `crates/ltr-swap/src/rounds.rs` | When a maker's service last ran: no lock for what it accepted before a gap |
| `crates/ltr-wallet-api/src/swap/` | The apps' swaps (feature `swap`): the runtime (one engine per loaded wallet, keys by lock state, the stepping loop), the wallet glue, the swap methods (docs/WALLET.md, "Swaps") |
| `apps/wallet-web/src/pages/Swap*.tsx` | The swap screens of the desktop (and Android) app; the browser wallet only links to the apps |
| `crates/ltr-swap/src/makerlist.rs`, `contrib/makers/` | The signed maker list |
| `bins/ltr-maker/` | The maker kit (`docs/MAKER.md`) |
| `contracts/evm/` | `SwapLock`, the Ethereum lock (Solidity 0.8.28, Foundry tests, gas report, design notes) |
| `crates/ltr-swap/src/eth/` | Ethereum: keys (`m/44'/60'/7'/0/n`), EIP-1559 transactions, ABI, the contract's ids and events, the JSON-RPC quorum, the memo of Ethereum pairs, terms, the engine of Ethereum pairs (`EvmEngine`) and its restore |

## A swap, step by step
1. The app asks a maker for a quote (valid 60 s) and accepts it with `H` and its keys. The maker signs the
   terms with `T1 = MTP1 + D1` and `T2 = MTP2 + D2`, unless the quote ended while it read the chains: it looks
   once more just before it signs, and nobody can have locked anything then. The app rebuilds both locks from the terms and stores
   them; nothing is locked yet.
2. The taker funds C1 with the memo beside the lock (I1 first). Selling BTC, the user sends BTC to the swap's
   deposit address from any wallet; the app then moves it into the HTLC and pre-signs the refund ladder.
3. After K confirmations of an exact match, the maker checks I2 and locks C2 (by `lock_by`; "Deadlines and timeouts").
4. After K confirmations of the maker's lock, and only if I3 holds, the taker claims C2, revealing `x`.
5. The maker reads `x` (mempool or chain) and claims C1.

A claim or a refund ends the swap once the spend of the lock has the confirmations that a lock needs (K; on Ethereum the
decisive block), whichever version of the transaction was mined. On main that is about an hour after it is in a block of
Bitcoin or Lataris: until then the swap shows `claiming` or `refunding` (a maker's swap that is only watched,
`watching`). The maker's use of `x` ends nothing for the taker: its swap is over once its own claim or its own refund is
final, or once the maker has both locks for good (`lost`). Once a lock is out, one rule decides every
next step and every ending, for both sides and all pairs (`crates/ltr-swap/src/course.rs`; the LIP, "How a swap goes on
and ends"). Three things are decided beside it: a maker that has not locked drops the swap when its time to lock or the
taker's time to pay has passed; a maker's swap that is only watched has rules of its own (`engine/watching.rs`); and the
early return through the joint leaf is asked for by the taker.

States (`record::State`): `accepted` → `locked` → `claiming` → `done`; `refund_pending` → `refunding` →
`refunded`; `abandoned` when nothing was or will be locked; `lost` when the other side claimed this side's lock with `x`
and its own lock came back to it before this side's claim was mined, both for good. A maker's swap can also be
`watching`: the maker locks nothing for it (any more), but one of the two locks was paid, or that cannot be read. Every
transaction is stored before it is sent and sent again after a restart, never rebuilt differently. One is taken back: a
taker's first claim that certainly reached no server ("When something goes wrong").

## Deadlines and timeouts
One table (`crates/ltr-swap/src/timeouts.rs`, `schedule`; `eth::terms::evm_schedule` for the Ethereum pairs) gives
each pair of networks and direction its time to fund (`fund_by`), the maker's time to lock (`lock_by`) and D1, M,
D2, R. The maker signs terms from it, the taker bounds them by it (`bounded`, `bounded_evm`) and I1–I3 check by it.

| Network, direction | To fund | To lock | D1 | M | D2 | R |
|---|---|---|---|---|---|---|
| Testnet and regtest, LTR → BTC | 10 min | 30 min | 12 h | 6 h | 6 h | 3 h |
| Testnet and regtest, BTC → LTR | 10 min | 30 min | 12 h | 8 h | 4 h | 1 h |
| Testnet and regtest, Ethereum pairs | 10 min | 30 min | 7 h | 4 h | 3 h | 1 h |
| Main, LTR → BTC | 10 min | 4 h 10 min | 17 h 10 min | 6 h | 9 h 40 min | 3 h |
| Main, BTC → LTR | 2 h | 6 h | 19 h | 8 h | 9 h 30 min | 1 h |
| Main, LTR → ETH or a token | 10 min | 4 h 10 min | 10 h 40 min | 4 h | 6 h 40 min | 1 h |
| Main, ETH or a token → LTR | 10 min | 1 h 1 min 12 s | 7 h 31 min 12 s | 4 h | 3 h 31 min 12 s | 1 h |

- **Why main differs.** The maker locks only after K confirmations of the taker's lock: on main 60 Lataris blocks
  (1 minute each), 6 Bitcoin blocks (10 minutes each) or Ethereum's `finalized` block (64 slots of 12 s). With the
  test networks' 30 minutes to lock, no swap could finish there. On main the maker may wait 4 times the expected time
  of K blocks after `fund_by`. The time of K blocks is a sum of K exponential gaps; the chance that it passes 4 K mean
  gaps is P(Poisson(4K) < K): 3.1 × 10⁻⁶ for Bitcoin's 6 blocks (1.3 × 10⁻⁵ when the lock waits one more block to be
  mined; its fee aims at 2 blocks), 1.5 × 10⁻⁴⁴ for Lataris's 60 (5 × 10⁻¹⁰ at half the hash rate). A late lock is not
  a loss: the maker does not lock and the taker refunds at T1.
- **Bitcoin's lag.** Bitcoin's median time past runs about an hour behind its tip, with a spread of about 25
  minutes drawn afresh at each read; hours apart, the lag at acceptance (where T1 and T2 are taken) and at the
  maker's lock are independent, and with I2's 30 minutes alone 19 to 26 % of honest swaps were refused. On main,
  with Bitcoin on either side, D1 is 1 h 30 min longer (M and every margin kept; only the taker's refund comes
  later) and I1 allows 1 h 30 min of drift (I3 alone guards the reveal). Simulated on Poisson blocks with the lag
  drawn at each check, at most 0.75 % of honest swaps are refused at any one check, funding at the end of the time
  to fund and locking at the end of the time to lock (`honest_main_swaps_pass_i1_i2_i3_whatever_the_bitcoin_lag`);
  a refused swap refunds, nothing is lost.
- **D1 and D2** grow by exactly what `lock_by` grew past the base 30 minutes, so a maker locking as late as allowed
  leaves the taker every margin the design gave one locking at 30 minutes: M between the refunds, R + 30 min at I2,
  1.5 to 2.5 times K blocks' expected time for the maker's lock to be confirmed before the taker must reveal. A
  property test runs every row and direction (`the_table_agrees_with_bounded_i1_i2_i3`). I1's slack is the time to
  fund and 5 minutes more (15 minutes on the test networks).
- **The deposit when selling BTC.** The taker funds only from confirmed deposits, so a lock is only ever built on
  coins that cannot be replaced: a deposit that is double-spent, replaced by fee, or whose transaction id changes
  (legacy inputs) never leaves a lock or a pre-signed refund that spends nothing, and a deposit that confirms too late
  simply stays at the deposit address (`sweepswapdeposit`). On main the deposit has 2 hours to confirm (sent within
  10 minutes, the chance of no block in the 110 that are left is e⁻¹¹, 1.7 × 10⁻⁵). Funding from an unconfirmed
  deposit would save about one block but would need the engine to detect a lock that vanished with its parent, and a
  low-fee parent would keep the lock from confirming before `lock_by`, locking the coins until T1. A maker can give
  less time to fund (`risk.fund_by`), which shortens the taker's free option during the deposit.
- **Mixed versions.** A taker of this version refuses terms whose time to lock is shorter than the table's wait
  ("the maker's time to lock is shorter than the confirmations it waits for"), and an older taker refuses this
  version's main terms (their refund times are later than it allows): both at acceptance, before anything is
  locked. Records stored before keep their signed times; on main an older record not yet funded is abandoned at I1,
  and one already funded refunds as before. The test networks' times are unchanged.

## When something goes wrong
| What | What happens |
|---|---|
| The maker never locks, or locks late or the wrong amount | The taker never reveals; it refunds at T1, or earlier through the joint leaf if the maker co-signs (`taker_abort`) |
| The taker never funds | 15 minutes after `fund_by` with no lock of the taker for the agreed amount visible on any source (mempool included), the maker drops the acceptance; a payment of another amount (dust) keeps nothing, a source that cannot be read drops nothing |
| The taker is offline after the maker locks | Back before `T2 − R`: it claims. Later: it refunds at T1; the maker refunds at T2 |
| The maker is offline after the reveal | It claims C1 when back, before T1 (else its loss) |
| The maker's records are an older copy | It never locks for a swap that was accepted before its service stood still for more than 5 minutes, nor at an address that was paid before, whoever paid. A swap that it will not lock ends at once only if neither lock was ever paid; else it is watched: C1 is claimed when `x` is shown, what is unspent at the maker's own lock comes back after T2, and the swap ends once C1 is claimed, or after T1 with nothing left. A source that fails, disagrees or is behind counts as neither, nor do blocks of before the stop. The early abort is signed only where it cannot have locked: blocks of after the stop show the taker's lock with fewer than the agreed confirmations. Two kits on copies of one file are not told apart: never run them. What this cannot see: docs/MAKER.md, "Keys and backups" |
| `x` is public, and the taker's claim is not mined: no mempool has it any more, or it was sent before the device was wiped | From then on nothing is left to protect. As soon as any source shows `x` in a spend of either lock, the taker claims the maker's lock at once (`course.rs`, `engine/settle.rs`, `eth/engine/settle.rs`): without I3, confirmations or a word of the user on the amount, whatever a restored swap finds there above the cost of the claim, also after T2, over a refund that is only in the mempool, and also where one source alone shows the lock. A lock that is not found, or a source that fails, is behind or says something else, ends nothing, and the next step looks again. If the maker's refund was mined first and for good, the swap is `lost` when the maker has the taker's lock too, else the taker's lock is refunded at T1 |
| The taker's first claim is stored, but the servers of that chain cannot be reached | It counts as sent, and `x` as public, unless every one of them failed for certain before a byte of the claim left: its name has no address, nothing takes the connection, TLS is not set up (`SwapError::NeverLeft`). A timeout, an answer, a refusal and the end of the app in between all count as sent. If none was reached, the swap is as it was before the claim: it shows `not_sent`, makes all checks again at the next step, and refunds at T1 if they fail for good. The phone's light client cannot tell (it keeps a transaction for the next peer), so there a claim always counts as sent |
| A chain stalls or a tip is stale | I1–I3 refuse; nothing is revealed; a stalled chain opens no refund |
| Sources disagree | No reveal, no lock; the swap shows "needs attention" |
| A Bitcoin refund is stuck | RBF to twice the fee every 2 blocks up to 20 % of the value, then a CPFP child; a locked wallet sends the top pre-signed rung |
| A Lataris lock, claim or refund is stuck | Sent again, then replaced at twice the fee (a lock: a fee-paying payment from its change) on a schedule set by the time left to its timeout; locked or not; every step is in the swap's record ("Fees of the Lataris side") |
| The device is wiped | `Engine::restore` rebuilds every swap from the words and the chains. The words do not hold the agreed amounts: a swap still waiting for its claim shows the amount found in the maker's lock and claims it only once the user confirms it (`confirmswap`; `Engine::confirm_restored`). Not confirmed in time, `x` is never revealed and the own lock comes back at T1 |

## In the apps
`ltr-walletd` (the desktop app's wallet service, and the Android app's in-process one) runs the taker's side
for its wallet: `--swap-esplora` (two or more) or `--swap-bitcoind` for Bitcoin, its own node for Lataris.
`--swap-proxy` sends all of it but the servers on this computer through Tor (docs/WALLET.md, "Swaps"; the desktop
app's "Use Tor" sets it), and then a swap's deadlines need Tor to answer as well as the servers.
The desktop app gives the testnet's wallet service two Bitcoin signet Esplora servers by default
(`https://mempool.space/signet/api` and `https://blockstream.info/signet/api`, different operators); the user can
change them in Settings and restore the defaults (docs/DESKTOP.md, "Swaps"). Regtest and main have no default.
The Android app reads the same servers, fixed in the release (it has no Settings screen for them), and its light
client prices the Lataris side (the lock's funding, the claim and refund leaf spends) at the wallet service's fee rate,
bounded by the relay floor and the wallet's cap (docs/LIGHT.md, "Fee rates"; docs/ANDROID.md, "Swaps").
- **When a Bitcoin server is asked** (security review D, L4): only for an open swap (the records are the reason), when
  the user opens the Swap screen to quote or start one, or when they ask `restoreswaps` ("Look for swaps in the
  recovery words"). An unlock of a wallet with no swap records asks none, so a testnet user who never swaps sends no
  seed-derived deposit script to mempool.space or Blockstream. The one scan by itself is for a wallet *restored from its
  words* ([WAL-8]), after its first scan, until it was complete once (after a failure again a minute later, then twice
  as long each time, at most 6 hours): the device it replaces may have had open swaps whose refunds only
  this wallet can send, which is the safety the restore design needs; a wallet made here from new words has none.
- The wallet funds its lock with a PSLT of its own (`Wallet::create_tree_funding_pslt`: the tree output and the
  memo), under the service's send lock, and records it as sent before the engine stores and broadcasts it.
  Claims and refunds pay a receive address of the wallet (Lataris) or, selling LTR, the Bitcoin address the
  user gave; Bitcoin refunds pay the swap's deposit address. What that address holds (a refund, the funding's
  change, a deposit that came late or short) shows in `getswap` as `deposit_left`, and `sweepswapdeposit` moves
  what the swap does not need to an address the user gives (`crates/ltr-swap/src/engine/sweep.rs`; docs/WALLET.md,
  "Swaps"): stored in the record before it is sent, like every other transaction.
- Records are swap rows of `wallet.redb` ([WAL-13] kind 8; 6 and 7 are the browser vault's kinds): sealed
  with the rest of an encrypted database. They hold no secret, so when such a database seals at a lock the
  open swaps' records stay in memory (`Wallet::hold_swap_rows`, `WalletStore::hold_open_swaps`): those swaps
  claim, refund and bump their fees while it is locked, and their changes are written at the next unlock (a
  process that stops before then loses them; the chains keep what was sent, and the next unlock reads them
  again). Nothing new starts while locked. After a restart the records are sealed until the first unlock.
- While unlocked the engine holds every swap key; locked, only those of open swaps (`SwapKeys::retain`), so
  swaps finish while the wallet is locked; after a restart, no key until the first unlock: what was sent before
  is sent again where the records can be read, and nothing new is signed. A start or a quote
  waiting on a maker gives up at the lock (`SwapRuntime::revoke_keys`), so the engine holding the seed never
  outlives it by more than a moment.
- The swap screens (New swap, Your swaps, one swap) read `getswap`; the Swap tab shows where
  `getswapinfo.available` (on every network). A swap found through the recovery words that waits for its amount (`can_confirm`) is marked
  in Your swaps as needing attention, and its page shows the amount found in the maker's lock, claimed only once the
  user confirms it there (`confirmswap`).
- **Ethereum pairs** (ETH and USDC, desktop and Android): `--swap-eth-rpc` (two or more JSON-RPC operators) and
  `--swap-eth-deployment` (the pinned `SwapLock`: chain id, address, code hash, USDC, first block). The runtime builds
  the engine of Ethereum pairs once the operators answer (chain id and code hash checked) and tries again every
  minute while they do not; each pair says why it waits (`no_ethereum_sources`, `no_ethereum_deployment`,
  `ethereum_unreachable`). Records are swap rows of the same database, tagged apart from the Bitcoin pairs'; keys
  follow the lock state the same way (`EthKeys::retain`). The claim pays the swap's own address; once the swap ends
  the engine sends what that address holds (the coins, a refund, unused gas) to the address the user gave at the
  start (`eth_address`). The desktop and Android apps share their testnet defaults, public Sepolia endpoints (a test
  keeps the two lists the same). The release pins each network's `SwapLock` (`ltr_swap::eth::release`: the runtime
  code hash, and the address once deployed); a `--swap-eth-deployment` file must run the pinned code, and on a public
  network with no pin (main, until a release pins its code) every file is refused. No address is
  pinned yet, so the pairs show as not open until the owner deploys `SwapLock` (`contracts/evm/README.md`, "Deploying").

## Fees of the Lataris side
A swap's Lataris transactions are priced once, when built: at the node's estimate, or on Android at the wallet
service's rate (docs/LIGHT.md, "Fee rates"). One left unconfirmed past its timeout lets the counterparty's competing
spend in: the maker's refund at T2 against the taker's claim of its LTR (the maker would end with both), the taker's
refund at T1 against the maker's claim. So both engines (`Engine`, `EvmEngine`) follow every Lataris transaction the
wallet can sign again until it has a confirmation (`crates/ltr-swap/src/lataris/bump.rs`):

| Transaction | Deadline (Lataris median time past) | How its fee is raised |
|---|---|---|
| A claim of the counterparty's lock | that lock's refund time (T2 for the taker, T1 for the maker) | signed again with the swap's key at a higher fee (RBF) |
| A refund of its own lock at T | T + R | the same |
| The taker's lock | `lock_by` | a fee-paying payment from the lock's change (CPFP) |
| The maker's lock | T2 − R | the same |

- **Schedule.** Unconfirmed after 2 blocks, it is sent again (the light client sends it to every peer it is connected
  to, not only the two a first send reaches). Once half the margin left at its last send has passed, it is replaced;
  the next replacement comes at half of what is left then, and so on, at least 3 blocks apart, and every 3 blocks
  once the deadline has passed. A claim or refund the node does not hold (refused for its fee, or dropped) is replaced
  at once.
- **Replacement.** The Lataris mempool replaces any conflicting transaction that pays more, with no signalling
  (SPEC [POL-6]), so a claim or refund is replaced rather than given a child: each replacement pays twice the fee
  before, at least the current rate and [POL-6]'s minimum (the fee it evicts plus 1 unit/vB), out of the swap's own
  output. Every version sent stays the swap's own: an earlier one that is mined instead ends the swap the same way.
- **Caps.** A replacement never pays more than the wallet's fee cap (100 units/vB, 0.01 LTR) or 10 % of the amount it
  moves; at the cap it is noted once ("the fee is at the cap") and only sent again.
- **The user's other coins.** A lock's fee-paying payment spends the lock's change, so it is the only fee taken from
  the user's other coins: one per lock, at most 1 % of the swap amount and never more than the wallet's fee cap. It
  is made only while the wallet is unlocked (it needs the wallet's keys), and its fee is in the swap's record and its
  details. A lock without change of the wallet's is only sent again.
- **Locked wallet.** Claims and refunds are signed with the swap's own key, which the engine keeps for open swaps
  while the wallet is locked (`SwapKeys::retain`), so they are sent again and replaced then too. After a restart the
  engine has no key until the first unlock; until then they are only sent again, and from an encrypted database not
  even that.
- **Record.** Each swap record holds `ltr_fees`: what is followed (its deadline, every version sent, the plan to sign
  it again, without the preimage) and every action, with the fee before and after and what the wallet's other coins
  paid. `getswap` lists them as `ltr_fees`; the swap screen shows them under "Fees raised" (in all thirteen
  languages).
- The joint early abort needs the maker's signature as well: it is sent again, never signed again. The maker kit
  follows its own claims, refunds and lock the same way (its lock's child spends the kit key's change).

## Ethereum pairs
The Ethereum leg is a lock in `SwapLock` (`contracts/evm/README.md`): a hashed-timelock vault with an
immutable allowlist (ETH, USDC, and USDT on main) and per-lock caps. A lock's id is
`keccak256(abi.encode(chainid, contract, token, amount, recipient, refundTo, hashlock, timelock,
keccak256(memo)))`. Anyone may claim it with `x` (`sha256(x) = hashlock`; the claim pays the recipient) or
refund it once the block timestamp reaches `timelock` (the refund pays `refundTo`); a payment that fails is
credited and withdrawn later, so a revealed `x` never strands a claim.

- Timeouts, both directions: D1 7 h, M 4 h, D2 3 h, R 1 h on the test networks, longer on main ("Deadlines and
  timeouts"); Ethereum's time is its latest block's timestamp.
- Taker selling LTR: its swap address must hold the claim's gas (estimate × 3) before it funds the Lataris
  lock; the app shows the address and the amount. Taker selling ETH or USDC: the amount and the gas are
  deposited to the swap address, which approves exactly (`approve(0)` first when an allowance is left) and
  locks with the memo.
- The memo of Ethereum pairs has version byte `0x02` (same keystream as the Bitcoin pairs' memo) and
  carries T1, T2, the Lataris sibling, the asset and the maker's address.
- The maker's API for these pairs is `/v1/evm/info`, `/v1/evm/quote`, `/v1/evm/accept` and
  `/v1/evm/swap/{id}`; quotes and terms have their own type bytes (`q`, `t`) and the same signatures.
- The swap index `n` is shared with the Bitcoin pairs (one counter for every chain).
- USDT exists only on the main network's list; the testnet's USDC is Circle's Sepolia token.
- The same protections as the Bitcoin pairs: one writer per swap (versioned records, a lock per swap); the taker
  refuses terms whose refund times lie more than D + 1 h past each chain's time, whose confirmations are not the
  networks' K, or whose `fund_by`/`lock_by` are late or leave too little time to lock; fees are the median of the operators' base fee and tip, at most
  1,000 gwei per gas and a 100 gwei tip, and a lock of ETH (or, selling LTR for ETH, the claim it will need) waits
  while its gas would pass 10 % of the amount; nothing ends a swap on one operator's word (statuses identical on every
  answering operator, a nonce counts as used only when all show it, the next nonce is a median), and a claim or refund
  ends one only in the decisive block (LTR: K deep); the tip must be one chain (the block two under the lowest tip
  identical everywhere, no tip older than it); a restore takes the
  largest matching lock, never reveals `x` for less than 0.01 ETH, 10 USDC or 600,000 LTR units, and above that only
  for the amount the user confirmed (`EvmEngine::confirm_restored`); nothing is quoted,
  accepted or locked on Lataris before policy trees are active; the kit rate-limits the `/v1/evm` routes per client
  and takes one acceptance at a time across both books.

## Records of another version
A record that the program cannot read (a newer version wrote it, or it is damaged) is left out, stays as it is and is
named (`EvmSwapStore::unread`, `SwapStore::unread`; the wallet's `restore_note`, the kit's log and `ltr-maker swaps`);
the other swaps go on. Do not go back to an older program while a swap is open: it does nothing for a swap that it
cannot read, and those made before this rule do nothing for any.

## Chain access
Bitcoin: the user's own `bitcoind` (`txindex=1`, `blockfilterindex=1`) alone, or at least two independent
Esplora servers checked against each other (tips within 2 blocks and 30 minutes, the median time past computed
from the last 11 headers, `BtcQuorum::tip_view`; locks by Merkle proof and header proof of work). A server
caught with a bad proof or another transaction is left out of that read; a confirmed lock then still counts on
one server's proof when two servers show the proof's block and each block counted above it, so one hostile
server of two does not stop a swap by lying about a lock, hiding it or calling it unconfirmed. While the two show different blocks, or
tips too far apart, nothing is decided and the swap refunds at T1 (`BtcQuorum::lock_facts`;
docs/lips/draft-swaps.md, "Chain reading"). What one server lists for an address is read for at most 30 seconds, and
a restore gives up on a server that lists what is not the wallet's, and says so. A listed transaction that the server
itself cannot give stops no new swap; with two servers, one that does not answer at all stops every new one until it
answers or is replaced in the settings. A swap is not started at an index a restore from the words might not get to
(50 in a row without a payment; a restore looks 100 ahead): the message names the wallet's own swap address to pay a
small amount to first. Fee rates are the median of the servers' estimates: for funding the
lower middle one of an even count, for a claim, a refund and their bumps the higher
(`BtcQuorum::deadline_fee_estimate`), so with two servers one answering low cannot price a transaction with a
deadline (review F, L3). Lataris: the local node.

Of an own `bitcoind`, what was paid to an address and what spent it is read through its block filters, from the first
block that can have either to the tip, each block once (`btc/rpc/scan.rs`), and its mempool transaction by transaction,
each once for all swaps (`btc/rpc/pool.rs`). Filters that have not reached the tip, or a spend that is known to exist
and is not found, are an error, never "nothing there".

A Bitcoin lock of this side that no server knows, and one of whose inputs another transaction has spent for good (as
deep as a spend has to be to be final, by the word of enough servers), can never be mined: the swap ends then, unless
`x` is public.

The taker's refund of a Bitcoin lock goes out once the servers' agreed median time past is later than T1, or, while
they do not agree on one (one of two is down), once this device's clock is: a refund that is sent too early is refused
and costs nothing.

What one server or operator may cost in one step of a swap is limited in one place, before every source of all three
chains, in the kit and in the wallets (`crates/ltr-swap/src/allowance.rs`): 400 requests and 45 seconds for reading,
with parts of their own for sending a claim or a refund and for what it is asked because of another one's answers, 600
requests and 115 seconds in all with two of them. One that has used up its part counts as down until the step is over;
the others have their own. The search for the events of an Ethereum lock ends at the operator's own newest block and
goes back as many blocks as fit into the time since the swap began (one per 6 seconds at the most), so a height that
somebody makes up neither lengthens it nor hides anything; what was read is kept, and the next step goes on behind it.
A transaction is proven once, however many of its outputs pay the lock's address, and its 32 largest are looked at.

Two addresses of one server (the same host name, whatever the port, path or user name) would confirm each other:
with such a list, of Esplora or of Ethereum servers, the wallet service gives no quote and starts no swap, and names
the server; open swaps go on. The maker kit does the same for its Ethereum pairs, with an error in its log at the
start, and gives no lock either for a swap it accepted before (`ltr_swap::net::distinct_servers`, which prints the
host only: the rest of an address may hold a key). Two names of one operator are not recognised: choosing independent
operators stays with the user.

Ethereum: at least two independent JSON-RPC operators. Every operator must be on the deployment's chain and
serve exactly the pinned runtime code. A lock counts when two operators show the identical `Locked` event, its
id rebuilds from its fields, its block is canonical on both and they agree on its status; decisions read at the
`finalized` block on main, 6 blocks deep on Sepolia (2 on a local chain), with the same block hash on every
operator. Tips may differ by at most 2 blocks and 30 minutes. Before the taker's first claim, which shows `x`, every
operator simulates the `release` of the same lock: the same checks and the same payment, without `x`, so an operator
that calls it off does not have `x`. A transaction whose block is reorganised away is sent again; one whose nonce
was taken is built again from the contract's state (the contract makes lock, claim and refund idempotent); one
pending for 3 blocks is replaced at 1.25× its fees. Once `x` is public a claim asks for no agreement: each
operator that answers gets a version built from its own nonce, fees and balance, replaced every 36 seconds
(`crates/ltr-swap/src/eth/engine/claim.rs`), so one operator that is down or lies stops neither the maker's
claim nor the replacement of the taker's. The refund of a lock past its time is sent the same way, through each
operator that itself shows the lock open and a block at or past T. A maker
sends both from one address per operator, so nothing an operator collected or broadcasts can stand in the line of
another one's; each address is kept in gas from the inventory address (docs/MAKER.md, "Gas for claims and
refunds"), and no Ethereum pair is quoted while the gas is not there. A taker has one address per swap
(docs/lips/draft-swaps.md, "Chain reading", also for what is left). After a restart with the wallet
locked, a claim or refund sent before is sent again as it is until it is mined; raising its fee needs an unlock. (In
an encrypted database the records themselves are sealed then, so nothing is sent before the first unlock.)

## Tests
```
scripts/heavy.sh cargo test -p ltr-swap --features sim   # unit tests and the engine against in-memory chains
scripts/heavy.sh cargo test -p ltr-maker                  # the kit
scripts/swap-e2e.sh                                       # end to end: bitcoind 32.1 regtest + latarisd regtest (with a claim the node refuses at its fee, replaced)
scripts/swap-e2e.sh walletd_                              # the same through ltr-walletd's API (the apps' path)
apps/mobile/scripts/swap-e2e.sh                           # the same through the Android app's own wiring, on the host
scripts/swap-e2e-eth.sh                                   # end to end: anvil (Foundry 1.10.1) + latarisd regtest
(cd contracts/evm && forge test)                          # the contract: unit, fuzz and invariant tests
```
`scripts/swap-e2e.sh` needs the official Bitcoin Core release, checked against its `SHA256SUMS` and builder
signatures and kept outside the repository (`LTR_BITCOIND`, default
`~/Downloads/lataris-plans/tools/bitcoind`). `scripts/swap-e2e-eth.sh` needs Foundry 1.10.1, checked
against its published SHA-256 and kept outside the repository (`LTR_FOUNDRY`, default
`~/Downloads/lataris-plans/tools/foundry-1.10.1`); it runs swaps each way with ETH and with a test token
standing in for USDC, forced refunds on both sides, a lying operator, a reorganisation on anvil, and a
restore next to a copied lock with a bogus memo. `apps/mobile/scripts/swap-e2e.sh` (the same `bitcoind`) runs the
Android app's wallet service and page bridge (`node::start_with_swaps`, `Bridge`) over its light client, against two
regtest `latarisd` serving filters: two LTR-for-BTC swaps, one claimed while the wallet is locked, one across a restart
of the app (docs/ANDROID.md, "Swaps").

## Not yet
- A swap from the Android app on a phone or the emulator against the testnet's servers (it runs on the host against
  regtest: `apps/mobile/scripts/swap-e2e.sh`).
- A `SwapLock` deployment on Sepolia (`contracts/evm/script/DeploySwapLock.s.sol`, run by the owner with a funded
  key) and its address and block in the release (`crates/ltr-swap/src/eth/release.rs`, which already pins the code
  hash of the script's Sepolia build); a manual pass with Circle's USDC.
- The engines of Bitcoin and Ethereum pairs are separate (`Engine`, `EvmEngine`); they share keys, the
  counter, the Lataris adapter and the checks I1–I3.
- SSHSIG verification of fetched maker lists comes with the release-signature code; until release keys exist,
  only the built-in list is used.
- A Python rescue script that derives every swap key from the words.
