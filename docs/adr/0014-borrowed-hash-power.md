# ADR 0014: Borrowed SHA-256 hash power: merged mining or honest confirmations
Status: **proposed** (2026-12-06). Confirmations are shown honestly now; merged mining is decided after the
testnet (review finding R-02). This ADR prepares that decision.

**Correction (2026-12-06, ADR 0017).** The 120-byte header cannot be mined by today's SHA-256 ASICs, so the
rentable ASIC hash power this ADR worries about cannot be pointed at Lataris as it stands; GPU and botnet
rental, and a future Lataris chip, can. Merged mining would bring the ASICs in; with ADR 0017 accepted
(option A, 2026-12-06) it is not pursued. Read this ADR together
with ADR 0017.

**Problem.** Lataris uses SHA-256d proof of work. A young Lataris network will have a tiny fraction of the
SHA-256 hash power that exists, and SHA-256 hash power can be rented by the hour. Whoever controls more
than the honest Lataris hash power for an hour can rewrite an hour of Lataris blocks, whatever the
confirmation count says. The cost of that is set by the rental market, not by Lataris.

**In the wallet.** The confirmation meter no longer calls a payment "Final". Its last step is "the usual
wait for large amounts", and from the first confirmation on it adds: confirmations are never final; how hard
they are to undo depends on the network's mining power against what an attacker could rent; on a young network,
wait longer for large amounts (`apps/wallet-web/src/confirm.ts`).

**Work on top of a payment.** `ltr-walletd`'s `gettransactionwork` (and the `work` field of `gettransaction`)
returns, for a confirmed payment, the chain work on top of it (`chainwork(tip) − chainwork(parent of its
block)`) and the seconds of work at the chain's recent rate, computed as the explorer's `work_behind` is; the
web wallet's transaction page shows it (`docs/WALLET.md`, "Work on top of a payment"). That figure is what an
attacker would have to redo. Still open: it is read from the node on trust, it is measured at the chain's own
rate (so it cannot show that the network is weak), `listtransactions` and the payment-requests page still
count blocks, and the absolute floor of hashes for crediting large deposits is not set.

**The options for the decision.**

| | (a) Merged mining with an established SHA-256 chain (AuxPoW) | (b) Plain SHA-256, honest about it | (c) Another hash function |
|---|---|---|---|
| Idea | That chain's miners commit to a Lataris block in their own coinbase and so mine both at once, for free | Keep the rules; publish hash rate, reorg depth and attack cost; advise merchants in work, not blocks | Leave the SHA-256 ASIC pool entirely |
| Security gained | Every pool of that chain that joins adds its whole hash rate | None by itself | Removes the rentable ASIC hash rate; GPU and botnet rental remain |
| Costs | A new header format and proof (consensus); the pools that join decide Lataris's hash rate, so a few pools may come to dominate; miners mine Lataris as an afterthought | Small; the risk stays | A new PoW: new code, new review; the honest ASIC miners are gone too |
| Reversibility | Hard fork to add or remove | n/a | Hard fork |

**Measurements needed before deciding** (on the public testnet):
- the hash rate the testnet attracts without merged mining, and its spread over miners;
- the price of renting that hash rate for an hour, from public rental markets, as a dollar figure for "an
  hour of Lataris work";
- an AuxPoW prototype on a separate testnet: header size, validation cost, pool integration effort.

**Proposed criterion.** Merged mining is adopted if, after 90 days of public testnet, renting an hour of the
network's hash rate would cost less than the value of a typical large payment, and an AuxPoW prototype passes
review. Otherwise (b) stays, with an explorer panel that shows the cost of an hour of work.
