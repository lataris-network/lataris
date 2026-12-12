# Swaps: LTR ↔ BTC

A swap trades LTR for BTC (or BTC for LTR) without anyone holding both sides. Both coins are locked to one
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
  `getswapinfo.available` (the testnet once policy trees are active there, and regtest).

## Chain access
Bitcoin: the user's own `bitcoind` (`txindex=1`, `blockfilterindex=1`) alone, or at least two independent
Esplora servers checked against each other (tips within 2 blocks and 30 minutes; locks by Merkle proof and
header proof of work). Lataris: the local node.

## Tests
```
scripts/heavy.sh cargo test -p ltr-swap --features sim   # unit tests and the engine against in-memory chains
scripts/heavy.sh cargo test -p ltr-maker                  # the kit
scripts/swap-e2e.sh                                       # end to end: bitcoind 32.1 regtest + latarisd regtest
scripts/swap-e2e.sh walletd_                              # the same through ltr-walletd's API (the apps' path)
```
`scripts/swap-e2e.sh` needs the official Bitcoin Core release, checked against its `SHA256SUMS` and builder
signatures and kept outside the repository (`LTR_BITCOIND`, default
`~/Downloads/lataris-plans/tools/bitcoind`).

## Not yet
- The Android shell attaches the swap runtime to its in-process service (`Service::attach_swaps`), with
  Bitcoin sources of its own; the light client then serves the blocks the tree-output index reads.
- Ethereum, USDC and USDT (the next revision): the chain types and checks are written to take a third chain.
- SSHSIG verification of fetched maker lists comes with the release-signature code; until release keys exist,
  only the built-in list is used.
- A Python rescue script that derives every swap key from the words.
