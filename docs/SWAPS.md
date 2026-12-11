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
| `crates/ltr-swap/src/lataris/` | Lataris: the three-leaf tree, the [`LatarisChain`] trait, `node.rs` (a `latarisd` and a one-key wallet), `sim.rs` (an in-memory double for unit tests) |
| `crates/ltr-swap/src/terms.rs`, `protocol.rs`, `client.rs` | Quotes and terms (canonical bytes, ML-DSA-65 signatures), the maker API, the HTTPS client |
| `crates/ltr-swap/src/timeouts.rs` | D1/M/D2/R, freshness, confirmations, the checks I1–I3 |
| `crates/ltr-swap/src/engine/` | The state machine for both roles, the refund watchdog, restore |
| `crates/ltr-swap/src/store.rs`, `record.rs` | Swap records, written durably before any broadcast |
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

## Chain access
Bitcoin: the user's own `bitcoind` (`txindex=1`, `blockfilterindex=1`) alone, or at least two independent
Esplora servers checked against each other (tips within 2 blocks and 30 minutes; locks by Merkle proof and
header proof of work). Lataris: the local node.

## Tests
```
scripts/heavy.sh cargo test -p ltr-swap --features sim   # unit tests and the engine against in-memory chains
scripts/heavy.sh cargo test -p ltr-maker                  # the kit
scripts/swap-e2e.sh                                       # end to end: bitcoind 32.1 regtest + latarisd regtest
```
`scripts/swap-e2e.sh` needs the official Bitcoin Core release, checked against its `SHA256SUMS` and builder
signatures and kept outside the repository (`LTR_BITCOIND`, default
`~/Downloads/lataris-plans/tools/bitcoind`).

## Not yet
- The swap screens in the desktop and Android apps, and keeping swap records in the wallet database ([WAL-13]
  kind 6); the engine takes any [`SwapStore`].
- Ethereum, USDC and USDT (the next revision): the chain types and checks are written to take a third chain.
- SSHSIG verification of fetched maker lists comes with the release-signature code; until release keys exist,
  only the built-in list is used.
- A Python rescue script that derives every swap key from the words.
