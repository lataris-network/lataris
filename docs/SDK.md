# TypeScript SDK: `@ltr/sdk`

`packages/sdk` is a typed client for the node's JSON-RPC API (docs/RPC.md) and the wallet service's
(docs/WALLET.md, "API"), for applications written in TypeScript or JavaScript: shops, the
point-of-sale app (docs/POS.md), scripts, services. It has no runtime dependencies (only `fetch`,
`TextEncoder`, `AbortController`), runs in Node 22 and later and in browsers, and is ESM with strict
types. The main network is live and its coins may have value, so try the SDK on regtest or the testnet first; the
package is `private` and not published.

## Layout

| File | What |
|---|---|
| `src/amount.ts` | exact amounts: `parseLtr`, `formatLtr`, `formatLtrFixed`, `toUnits`, `DUST_LIMIT`, `MAX_MONEY` |
| `src/address.ts` | Bech32m addresses ([ADDR-1]): `parseAddress`, `isValidAddress`, `encodeAddress`; `AddressOptions` (`activeVersions`) |
| `src/uri.ts` | payment links ([WAL-8]): `parsePaymentUri`, `formatPaymentUri`, `checkText` |
| `src/paylink.ts` | signed links to the pay page ([PAY.md](PAY.md)): `signPayLink`, `payLinkMessage`; server side only |
| `src/rpc.ts` | JSON-RPC 2.0 transport: Basic auth, timeouts, one retry after a 401 with fresh credentials, batches |
| `src/wallet.ts` | `WalletClient`: `getWalletInfo`, `getBalances`, `getNewAddress`, `getReceiveAddress`, `validateAddress`, `send`, `estimateFees`, `listTransactions`, `createInvoice`, `getInvoice`, `listInvoices` |
| `src/node-rpc.ts` | `NodeClient`: `getBlockchainInfo`, `getBlockCount`, `getBestBlockHash`, `getBlockHash`, `getBlockHeader`, `getBlock`, `getRawTransaction`, `sendRawTransaction`, `getTxOut`, `getMempoolInfo`, `estimateSmartFee`, `validateAddress`, `getConnectionCount` |
| `src/session.ts` | `WalletSession`: `ltr-walletd`'s browser API (and the POS server's) |
| `src/invoice.ts`, `src/confirm.ts` | `readInvoice`, `invoiceStatusText`, `confirmationMeter`: the web wallet's wording |
| `src/node.ts` (`@ltr/sdk/node`) | server only: `readCookie`, `cookieAuth`, `nodeCookiePath`, `walletCookiePath` |
| `vectors/wal8.json` | payment-link and address vectors copied from the Rust tests (which do not read the file yet) |

Every other method stays reachable with `client.call(method, params)`, which returns the raw JSON.

## Amounts

The services take amounts as decimal strings of LTR and return each amount as a decimal string and an
integer number of units. The SDK:

- takes `bigint` units or a decimal string (`AmountInput`); a `number` is refused (`AmountError`,
  reason `type`), and a `bigint` inside raw `call` parameters is refused too, because the services read
  a bare number as whole LTR;
- reads decimals with the services' own syntax (`Amount::from_str`): 1 to 9 integer digits, an
  optional point and 1 to 8 decimals; no sign, exponent, grouping or spaces; at most 21,000,000 LTR;
- returns `bigint` units, after checking that the decimal string and the units agree
  (`ResponseError` otherwise). A units value above 2^53 would lose precision in JSON; the string then
  disagrees with it and the answer is refused rather than rounded.

## Savings addresses (ADR 0020)

Versions 3 (P2SLH, `lt1r…`) and 4 (hybrid, `lt1y…`) have addresses, but `parseAddress` and
`isValidAddress` accept them only when the caller says they are active on the address's network:
`parseAddress(text, network, { activeVersions: [3, 4] })` (`AddressOptions`; the Python SDK's
`active_versions=(3, 4)`). By default no savings version is active, and such an address is refused with
reason `inactive`; a version the options cannot name (anything but 3, 4 and 5, besides 1 and 2) is refused
with `version`. `encodeAddress` writes every kind. The SDK never decides by itself that savings outputs
are active: that is a fact of the network the caller must know, and `getblockchaininfo` of the caller's own node
reports it: `savings.address_versions` is the list to pass (`docs/RPC.md`, "Savings outputs"; `raw.savings` in the
TypeScript and Rust SDKs' result). The address vectors in
`vectors/wal8.json` carry an optional `active_versions` list per vector.

## Policy-tree addresses (ADR 0019)

Version 5 (a policy tree, kind `p2pt`, `lt19…`) is opt-in in the same way, in all three SDKs, as in the Rust
decoder (`crates/ltr-primitives`): `parseAddress(text, network, { activeVersions: [5] })` (Python
`active_versions=(5,)`, Rust `active_versions(&[5])` with `parse_address_with`). Without 5 in the list, the
address is an unsupported version (reason `version`, as before), also when only the savings versions are listed;
the lists may name 1 to 5, and any other number is refused with `version`. `encodeAddress` (`encode_address`)
writes `p2pt` addresses. A node says whether it is active (the output type `p2pt` in its answers, `docs/RPC.md`);
the SDK never decides. The vectors are in `policy_tree_vectors` of `vectors/wal8.json`, checked by
`scripts/vectors/bech32m_ref.py --check` as well.

## Payment links and shared vectors ([WAL-8])

`parsePaymentUri(text, network)` follows `PaymentUri::parse` in `crates/ltr-wallet/src/payreq.rs` step
by step: trim Unicode White_Space (Rust's set, not JavaScript's), at most 4,096 bytes, scheme
`lataris` in any case, an address valid for the given network (never converted from another), then
`amount`, `label` and `message` percent-decoded (`+` stays a plus sign) and checked: an amount above
zero with at most 8 decimals, text of at most 256 characters without control or text-direction
characters (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069), no parameter given twice, any `req-`
parameter refused, other parameters ignored. `formatPaymentUri` writes the same canonical text as the
Rust `Display`, and refuses a link the parsers would refuse for its length.

`vectors/wal8.json` holds the cases of the Rust tests (`uris_round_trip_in_canonical_form`,
`amounts_are_exact_integers`, `required_parameters_unknown_to_the_wallet_make_it_invalid`,
`the_address_must_be_for_the_wallets_network`, `text_is_percent_decoded_and_checked`, `text_checks`),
transcribed with the Rust tests' address (program 7 × 32 on regtest), and the address vectors of
`crates/ltr-primitives/src/address.rs`, re-derived with the independent Bech32m reference (written from BIP350)
`scripts/vectors/bech32m_ref.py`. Cases built by repetition there (257-character labels, links over
4,096 bytes, 256 CJK characters) are in `src/uri.test.ts`. The Rust tests do not read the JSON file:
the two sides agree because the same cases are in both, so a change to one must be made to the other.

## Signed pay links

`signPayLink({ baseUrl, key, amount, reference, expires, text? })` returns the link that opens the order's
invoice on `ltr-walletd`'s pay page (docs/PAY.md): HMAC-SHA256 with WebCrypto, keyed with the pay key's 64
characters, over `"lataris-pay-link-v1"`, a zero byte, and each of the amount in units, the reference, the
expiry in Unix seconds and the text, each preceded by its UTF-8 length in four bytes, big-endian. It refuses
in a browser (`BrowserCredentialsError`: the key stays on the shop's server) and refuses every field the pay
listener would refuse (`PayLinkError` with `reason`, or `AmountError`). `vectors/pay-link.json` holds known
answers computed with Python's `hmac` module; `src/paylink.test.ts` and the wallet service's
`pay::link::tests` both run them.

**When to ship.** Signing a link and seeing the customer come back to the shop say nothing about the payment. Ship when
the wallet service's signed webhook first says `"confirmed": true`, for the order's own amount and in time (docs/PAY.md,
"When to ship"):

```ts
// after the signature, the timestamp and the event id are checked (docs/WALLET.md, "Webhooks")
const { invoice } = event;
const order = orders.get(invoice.label); // kept under every reference signed for it
if (order && event.network === "main") {
  const received = BigInt(invoice.received_units);
  const more = received > (order.received.get(invoice.label) ?? 0n);
  order.received.set(invoice.label, received); // what came for each reference, saved with the order
  if (order.decided) {
    // It may have been shipped. A payment was taken back, or one more came, which belongs to the customer.
    if (event.undone || more) await hold(order);
  } else if (event.confirmed) {
    order.decided = true; // once: later events say "confirmed" again
    const late = invoice.late || event.created > invoice.expires + 3600; // paid after the time to pay
    const all = [...order.received.values()].reduce((sum, units) => sum + units, 0n); // through every link
    if (late || all > received || BigInt(invoice.amount_units) !== order.amountUnits) await hold(order);
    else await ship(order);
  }
}
```

A held order waits for a person, also when it was shipped before: the customer may be owed a payment, or the shop one.

When the amount of an order changes, sign the new link with a new reference (`1042-2`) and give links a short expiry: an
older link can be opened and paid for its own amount until it expires.

`event.invoice.status === "paid"` alone means one confirmation, and a visit to the return URL is no proof of payment.

## Clients and credentials

```ts
import { NodeClient, WalletClient } from "@ltr/sdk";
import { cookieAuth, nodeCookiePath, walletCookiePath } from "@ltr/sdk/node";

const node = new NodeClient({ url: "http://127.0.0.1:47532/", auth: cookieAuth(nodeCookiePath("regtest")) });
const wallet = new WalletClient({ url: "http://127.0.0.1:47534/", auth: cookieAuth(walletCookiePath("regtest")), network: "regtest" });
```

`cookieAuth` reads the cookie file for the first request and again once after a 401, so a client keeps
working across a service restart (each start writes a new cookie). The default timeout is 30 s
(`timeoutMs`); every method takes `{ signal, timeoutMs }`.

A payment (`send`) waits up to `SEND_TIMEOUT_MS` (90 s, longer than the wallet service's 60-second wait for
its node) unless `timeoutMs` says otherwise, and takes `requestId`, your name for that one payment
(`checkRequestId`: 1 to 64 characters of `A-Z a-z 0-9 . _ : -`). A repeat with the same id and parameters
answers the first payment with `repeated: true` and pays nothing new. Before the first payment with an id,
the client asks `getwalletinfo` whether the service keeps ids (`request_ids: true`) and throws
`RequestIdUnsupportedError`, sending nothing, when it does not: an older service would ignore the id and pay
at every repeat. **After a timeout or a broken
connection the payment may or may not have been made: repeat it with the same `requestId` and the same
parameters until it answers, never with a new id** (docs/WALLET.md, "Paying once"). The Rust SDK
(`SendRequest::request_id`, `send_many_with_request_id`, `SEND_TIMEOUT`, `Error::RequestIdUnsupported`) and
the Python SDK (`request_id=` on `send` and `send_many`, `SEND_TIMEOUT`, `RequestIdUnsupportedError`) do the
same.

With `network` given (or learned from `getWalletInfo`), `WalletClient` refuses an address for another
network before any call, checks addresses the service returns, and checks invoice parameters with the
service's rules (`invoiceParams`: at least the dust limit of 5,000 units, text limits, expiry of 1 to
31,536,000 s, link length). `readInvoice` checks every invoice it returns: each field, each amount's
two forms, and that its `uri` is a valid link that asks for exactly the invoice's address and amount.

Credentials never go to a browser: `JsonRpcClient` throws `BrowserCredentialsError` when given `auth`
in a page. In a page, use `WalletSession.signIn(token)` or `WalletSession.resume()` against
`ltr-walletd --web-dir` (or the POS server), then `new WalletClient(session, session.network)`. The
session's cookie is HttpOnly; the page holds only the CSRF token.

## Errors

| Error | When |
|---|---|
| `AmountError` (`reason`: syntax, precision, range, zero, type) | an amount the services would refuse |
| `AddressError` (`reason`: encoding, case, checksum, variant, prefix, network, version, inactive, length, padding; `expected`, `found`) | an invalid address, one for another network, or a savings address the caller has not said is active |
| `TextError` (`reason`: length, characters) | a label or message the services would refuse |
| `PaymentUriError` (`reason`, `key`, `cause`) | a link that cannot be used |
| `TransportError` (`timedOut`) | no HTTP answer |
| `HttpError` (`status`, `body`), `AuthError` (401) | an HTTP status other than 200 |
| `ResponseError` | an answer that is not what the API documents |
| `RpcError` (`code`, `method`, `rpcMessage`) and `InsufficientFundsError` (-6), `WalletLockedError` (-13), `WrongPasswordError` (-14), `NoWalletError` (-18) | the service answered with a JSON-RPC error |
| `CredentialsError`, `BrowserCredentialsError` | a missing cookie file; credentials in a browser |

All are subclasses of `LtrError`.

## Wording

`invoiceStatusText` and `confirmationMeter` give the web wallet's words (ADR 0011): a payment not in a
block is "Payment seen, not in a block yet", never paid; a settled invoice is "Paid · 3 confirmations"
with the meter's advice by time of work (about a minute for small amounts, ten minutes for everyday
ones, an hour for large ones; block counts follow each network's spacing), and
`CONFIRMATION_CAVEAT` says that confirmations are never final.

## Build and test

```sh
pnpm --filter @ltr/sdk typecheck
pnpm --filter @ltr/sdk test                          # Vitest, fetch mocked
scripts/heavy.sh pnpm --filter @ltr/sdk build         # dist/ (JavaScript and .d.ts)
```

Workspace apps use the TypeScript source directly (the `ltr-source` export condition, or a Vite alias),
so they need no SDK build for type checks, tests or a Vite build. Code that Node runs (the POS
server, e2e harnesses) imports `dist/`: the root `pnpm build` builds `packages/*` with the apps, in
dependency order.

Not covered yet: the tests run under Node only (the browser-specific parts, `fetch` with a cookie
session, are exercised by the POS e2e in Chromium); there are no wrappers for PSLT, multisig or
mining methods (use `call`).

## Rust SDK: `lataris-sdk`

`packages/sdk-rust` is the same surface for Rust programs: addresses, exact amounts (`u64` units),
payment links, and a blocking JSON-RPC client (`JsonRpcClient`, `NodeClient`, `WalletClient`) with cookie
authentication and one re-read of the cookie after a 401. It is a workspace member with
`publish = false`; its README (`packages/sdk-rust/README.md`) lists what it covers and leaves out.

- Addresses are parsed by `ltr-primitives` (`Address::parse_for_active`), the node's own code, and the
  SDK re-exports `Address`, `AddressKind`, `ActiveVersions` and `Network`. The text is first checked in
  this SDK's order, so a refusal has the same `reason` word (`AddressErrorReason::as_str`) as here and in
  the Python SDK. Savings addresses (versions 3 and 4, ADR 0020) are refused with `inactive` unless the
  caller passes them as active (`parse_address_with`, `with_active_versions` on both clients).
- Amounts, links and the clients' checks follow `src/amount.ts`, `src/uri.ts`, `src/node-rpc.ts`,
  `src/wallet.ts` and `src/invoice.ts` (`readInvoice`); `send_many` and the spending options follow the
  Python SDK.
- The HTTP client is `ureq` (already a workspace dependency), with no TLS, no redirects and no proxy
  from the environment.

`scripts/heavy.sh cargo test -p lataris-sdk` runs its tests: `tests/vectors.rs` reads `vectors/wal8.json`
and `testdata/consensus/rules.json` in place; `tests/rpc.rs` uses a canned HTTP responder in the test
process, not a node.
