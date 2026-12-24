# @ltr/sdk

A typed TypeScript client for the Lataris node RPC (`latarisd`, docs/RPC.md) and the wallet service
(`ltr-walletd`, docs/WALLET.md). No runtime dependencies: it uses `fetch`, so it runs in Node 22 and
later and in browsers. ESM only, strict TypeScript.

The main network is live and its coins may have value. This SDK is not published as a package: try it on
regtest or the testnet before you let it handle real value.

```ts
import { WalletClient, formatLtr, invoiceStatusText } from "@ltr/sdk";
import { cookieAuth, walletCookiePath } from "@ltr/sdk/node";

const wallet = new WalletClient({
  url: "http://127.0.0.1:47534/",
  auth: cookieAuth(walletCookiePath("regtest")), // re-read after a 401: follows a restarted service
  network: "regtest",
});
const invoice = await wallet.createInvoice({ amount: "1.5", label: "Table 4", expiresIn: 900 });
invoice.amount; // 150000000n (units, a bigint)
invoice.uri; // "lataris:rlt1…?amount=1.5&label=Table%204", checked to ask for this address and amount
const now = await wallet.getInvoice(invoice.id);
invoiceStatusText(now).text; // "Waiting for payment", "Paid · 1 confirmation", "Underpaid · …"
```

## What it gives you

- **Exact amounts.** Amounts are `bigint` units (10^8 per LTR) or decimal strings of LTR (`"1.5"`).
  A JavaScript `number` is refused; nothing passes through floating point. `parseLtr`, `formatLtr`,
  `formatLtrFixed`, `toUnits`. Results carry each amount twice (`"1.50000000"` and `150000000`); the
  SDK reads both and refuses the answer when they disagree.
- **Addresses** ([ADDR-1]): `parseAddress`, `isValidAddress`, `encodeAddress`: full Bech32m checks
  (checksum and its variant, case, prefix, version, length, padding), per network.
- **Payment links** ([WAL-8]): `parsePaymentUri`, `formatPaymentUri`, `checkText`, with the same rules
  and canonical form as the Rust parser in `crates/ltr-wallet/src/payreq.rs`.
- **Pay links**: `signPayLink` signs the link to an order's payment page on `ltr-walletd`'s pay
  listener (docs/PAY.md), on the shop's server only; known answers in `vectors/pay-link.json`. Ship when the
  signed webhook says `"confirmed": true` for the order's own amount (docs/PAY.md, "When to ship"); a visit to the
  return URL is no proof of payment.
- **Clients.** `WalletClient` (balances, addresses, `send`, invoices, fees, history), `NodeClient`
  (chain info, blocks, transactions, mempool, fees, `validateAddress`, `sendRawTransaction`), and
  `call(method, params)` for anything else. `JsonRpcClient` is the transport (JSON-RPC 2.0, Basic auth,
  timeouts, batches).
- **Browser sessions.** `WalletSession` speaks `ltr-walletd`'s web API (sign-in token, session cookie,
  CSRF header); `new WalletClient(session)` then works in a page. The point-of-sale server
  (`apps/pos/server`) speaks the same protocol.
- **Typed errors.** Every error is an `LtrError`: `AmountError`, `AddressError`, `TextError`,
  `PaymentUriError` (each with a `reason`), `TransportError`, `HttpError`, `AuthError`,
  `ResponseError`, `RpcError` and its subclasses `InsufficientFundsError`, `WalletLockedError`,
  `WrongPasswordError`, `NoWalletError`, `CredentialsError`, `BrowserCredentialsError`.
- **Honest status words.** `invoiceStatusText` and `confirmationMeter` use the web wallet's wording:
  nothing is called paid before it is in a block, and no number of confirmations is called final.

## Credentials stay on a server

Node and wallet credentials unlock the whole API; the wallet's can spend. `JsonRpcClient` refuses
`auth` when it runs in a browser (`BrowserCredentialsError`). A page talks to its own server, or to
`ltr-walletd`'s browser API through `WalletSession`. Cookie-file helpers live in `@ltr/sdk/node`.

## Tests

`pnpm --filter @ltr/sdk test` (Vitest, `fetch` mocked). The payment-link and address cases are copied
from the Rust tests into `vectors/wal8.json`; the Rust tests do not read that file yet. More in docs/SDK.md.
