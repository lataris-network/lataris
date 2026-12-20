# Point of sale: `apps/pos`

A counter app for asking for payments in LTR: type an amount, show a QR code, watch the payment
arrive, print a receipt. It is built on `@ltr/sdk` (docs/SDK.md) and the Reserve design of
`@ltr/ui-kit`. The main network is live and its coins may have value: try the till on regtest or the testnet first.

```
browser (the till) ──session + CSRF──▶ POS server (apps/pos/server) ──cookie auth──▶ ltr-walletd ──▶ latarisd
                                        passes on ONLY createinvoice and getinvoice
```

## Running it

```sh
scripts/heavy.sh pnpm --filter '@ltr/pos...' build      # the SDK, the server and the app
node apps/pos/server/dist/main.js --network regtest     # http://127.0.0.1:47538/
```

The server reads `ltr-walletd`'s cookie (`~/.lataris/<network>/wallet/.cookie`, or `--wallet-cookie`),
or `LTR_WALLET_RPCUSER` and `LTR_WALLET_RPCPASSWORD`. It reads the cookie again after a 401, so it
follows a restarted wallet service. The wallet does not need to be unlocked: making and reading
invoices uses no key.

| Option | Default |
|---|---|
| `--network` | required: main, testnet or regtest (`devnet`, the test network's identifier, is accepted as the same network) |
| `--wallet-url` | `http://127.0.0.1:<RPC port + 2>/` |
| `--host`, `--port` | 127.0.0.1, the node's RPC port + 6 (main 47338, testnet 47438, regtest 47538) |
| `--allow-nonloopback` | needed for any other address; then `LTR_POS_ACCESS_TOKEN` is required: 32+ random characters from `A-Z a-z 0-9 . _ ~ + / = -`, for example `openssl rand -hex 32` |
| `--allow-host NAME` | another accepted `Host` name (repeatable): the name or address a till on the network opens, or a reverse proxy's name. Needs `LTR_POS_ACCESS_TOKEN`, even when the server listens on loopback. A wildcard `--host` (`0.0.0.0`, `::`) needs at least one: the server answers only to the names it knows (421 otherwise) |
| `--public-url https://…` | none: the `https://` address the tills open through a TLS reverse proxy (for example `https://till.example.com/`). Printed first as the link to open, and its host name (with its port, if not 443) accepted as an `--allow-host` name is, so it needs `LTR_POS_ACCESS_TOKEN` too. A session made through it gets a `Secure` cookie, which the till's browser never sends over plain `http://`. The server refuses to start with an `http://` address, or one with a path, query, fragment or credentials |
| `--tls-cert FILE`, `--tls-key FILE` | none: the server's own certificate chain and private key (PEM), given together. The server then speaks HTTPS itself and every session cookie is `Secure`. Both are read and checked at start: restart the server after renewing them |
| `--trusted-proxy ADDR` | none: a reverse proxy (an address, or a network as `ADDRESS/PREFIX`; repeatable, or comma-separated) whose `X-Forwarded-For` names the till. Wrong access tokens are then counted per till rather than for every till behind the proxy. The header is read only on connections from these addresses, from its right end (the address the proxy appended), past any further trusted proxies; from anyone else it is ignored |
| `--insecure-lan` | off: serve the network over plain HTTP anyway (below). The server prints a warning on start. For a test on a network you control only |
| `--invoice-expiry` | 900 s (at most 86,400); the till may ask for less, never more |
| `--invoices-per-minute` | 30 |
| `--static-dir` | `apps/pos/dist` |

With an access token, each browser signs in once with `https://<name>/#token=<token>`, or by
pasting the token or that link on the sign-in screen. The till takes the token exactly as written,
case kept (`apps/pos/src/token.ts`); the server refuses to start with a token that has other
characters than those above, since they would not stand in the link unchanged, and with a token made
by hand: one run of characters repeated, fewer than 128 bits by the size of its character set, or
characters that repeat too often to be random. A `#token=` part is removed from the address bar and
history whether or not it signs in.

**Tills on the network need HTTPS.** Over plain HTTP anyone on the shop's network can read the access
token and the session cookie, and can change the payment address and amount a till shows, so that
customers pay someone else. A server reachable from other machines (a `--host` other than loopback, or
any `--allow-host`) therefore refuses to start unless it holds a certificate (`--tls-cert`,
`--tls-key`) or sits behind an HTTPS reverse proxy named with `--public-url`. The proxy reaches the
server over loopback (or a container network that only the proxy shares with it), but whoever reaches
the proxy reaches the server, so the server also needs an access token whenever another name is
accepted.

```sh
export LTR_POS_ACCESS_TOKEN=$(openssl rand -hex 32)
# Behind an HTTPS reverse proxy on this machine (contrib/deploy/pos), answering as till.example.com:
node apps/pos/server/dist/main.js --network testnet --public-url https://till.example.com/
# With its own certificate for till.lan, on the shop's network at 192.168.1.20 (the tills resolve till.lan to it):
node apps/pos/server/dist/main.js --network testnet --host 192.168.1.20 --allow-nonloopback --allow-host till.lan \
  --tls-cert /etc/lataris-pos/till.lan.crt --tls-key /etc/lataris-pos/till.lan.key
```

`--insecure-lan` lets the server answer the network over plain HTTP anyway, with a warning on start
that says what anyone on that network can then do. It exists for a test on a network you control; do
not take payments that way.

On start the server prints the addresses a browser can open: the `--public-url` first when there is
one, then the listen address unless it is a wildcard, and each `--allow-host` name.

For development, `pnpm --filter @ltr/pos dev` serves the app with Vite and proxies `/api` to a running
POS server (`LTR_POS_API`, default `http://127.0.0.1:47538`). The proxy (`apps/pos/dev-proxy.ts`)
gives the POS server its own `Host`, and changes `Origin` to match only for requests from the dev
server's own page, so the server's same-origin check passes for that page and still refuses any other.

## Screens

- **Amount.** A keypad (and the keyboard: digits, `.` or `,`, Backspace, Escape, Enter) builds a
  decimal of LTR; it cannot type more than 8 decimals or 9 integer digits. The amount is read exactly
  by the SDK, never through a floating-point number. At least 0.00005 LTR (the dust limit). An
  optional note (for example "Table 4") becomes the invoice's label, shown to the customer's wallet.
- **Invoice.** The QR code of the invoice's `lataris:` link, its address and link (copyable), and a
  countdown to expiry. The status is polled every 2 seconds (every 5 once it is in a block, underpaid
  or expired; no more once a paid invoice reaches the large-amount wait) and announced to screen
  readers.
- **Live status,** in the wallet's own words (docs/WALLET.md, "Payment requests"):

  | Status | The till says |
  |---|---|
  | `unpaid` | "Waiting for payment" |
  | `pending` | "Payment seen, not in a block yet": not paid yet, and it could still be replaced |
  | `paid` | "Paid · N confirmations", with the confirmation meter (about a minute of work for small amounts, ten minutes for everyday ones, an hour for large ones) and "Each confirmation makes a payment harder to reverse" |
  | `overpaid` | as paid, plus how much more was paid in blocks (settle it outside the app); a payment only seen, not in a block yet, is named apart and never counted towards that difference |
  | `underpaid` | how much is missing, and "Ask for the rest": a new invoice for the difference (when it is at least the dust limit) |
  | `expired` | "Expired unpaid", and "Charge again" (only with nothing paid) |

  An expired invoice is still polled, every 5 seconds: the wallet turns it into `pending`, then `paid`
  (or `underpaid`, `overpaid`) when a payment arrives after the expiry, and the till shows that with
  "after it expired". "Charge again" first reads the invoice once more and is withdrawn if a payment
  has arrived. The QR code is hidden once anything is seen, so nobody pays twice; in its place the till
  says "received" only once the payment is in a block and makes up the amount (a payment only seen
  is "seen, not in a block yet").
- **Receipt.** Once the invoice is paid or overpaid: amount, amount received, the status when printed,
  time, network, address and transaction ids, with the caveat that confirmations are never final.
  Print hides the controls. The amount received counts only payments in blocks; one only seen is
  listed apart, as not in a block yet.

"Cancel" only leaves the screen: the invoice stays in the wallet and a payment to it still arrives there.

A page reload reopens the invoice on screen (its number is kept in the tab's `sessionStorage`). When
the till can no longer follow an invoice, because the POS server restarted (it follows only the
invoices it made since it started) or the wallet does not know it, the till says "No longer
followed": it hides the code and the payment link, stops polling, offers no "Charge again", and tells
the cashier to check that invoice in the wallet before charging again, since the customer may have
paid.

## Security

The server is the only part that holds wallet credentials. What it does:

- **Two methods only.** `createinvoice` and `getinvoice`; every other method (`send`, `getbalances`,
  `listinvoices`, `revealmnemonic`, `stop`, …) is answered 403 without reaching the wallet. One call
  per request, no batches, named parameters only.
- **Its own invoices only.** `getinvoice` works for invoices this server made since it started (kept in
  memory), so a till cannot read other invoices' labels and amounts. After a server restart, follow
  older invoices in the wallet (`ltr-wallet-cli call getinvoice <id>` or the web wallet); the till
  says so for the invoice on its screen (above).
- **Checked parameters.** `createinvoice` takes `amount` (a decimal string), `label`, `message` and
  `expires_in` (up to the server's expiry) and nothing else, checked with the SDK's `invoiceParams`
  before the wallet sees them; at most 30 new invoices a minute (each uses a fresh address, and many
  unpaid invoices in a row widen the restore gap, docs/WALLET.md).
- **Checked answers.** Each invoice from the wallet is read by `readInvoice`: an invoice whose link
  asks for another address or amount than the invoice's is not passed to the till (502).
- **The browser side,** as `ltr-walletd`'s web API: an HttpOnly `SameSite=Strict` session cookie named
  after the port, also `Secure` when the request reached the server over TLS or came through the
  `--public-url` address (its name in `Host`; `X-Forwarded-Proto` is not trusted), and without it over
  plain `http://` on loopback (or on the local network with `--insecure-lan`), where a browser would not keep a `Secure` cookie; `X-CSRF-Token` on every call; `Origin` equal to the server's own and `Sec-Fetch-Site`
  same-origin when sent; `Content-Type: application/json` (so an HTML form cannot post); a known `Host`
  on every request, against DNS rebinding (421 otherwise); a 16 KiB body limit; sessions in memory (at
  most 32, 8 idle hours). Pages get `Content-Security-Policy: default-src 'self'` (no inline script,
  `frame-ancestors 'none'`), `X-Frame-Options: DENY`, `nosniff`, `no-referrer`.
- **Loopback by default.** Any other address needs `--allow-nonloopback` and an access token, and so
  does any `--allow-host` (a reverse proxy connects over loopback). A server reachable from other
  machines also needs TLS, its own (`--tls-cert`, `--tls-key`) or a reverse proxy's (`--public-url`),
  unless `--insecure-lan` is given (above). Without `--allow-host`, the server answers only to its
  loopback names, so a proxy that passes its own `Host` on is refused (421); a proxy configured to
  rewrite both `Host` and `Origin` to the loopback address bypasses this check: run any server
  reachable from another machine with the token.
- **The access token.** At least 32 characters, refused at start when it looks made by hand (above).
  It is compared in constant time, with a 250 ms delay after a wrong one. An address that sends 5
  wrong tokens waits 30 seconds before its next attempt is taken, then twice as long after each further
  wrong one, up to 15 minutes (429 with `Retry-After`; the right token is refused too until the wait is
  over). An IPv6 client counts by its /64. At most 1,024 addresses are tracked; one with no wrong token
  for an hour starts afresh. Behind a reverse proxy every till reaches the server from the proxy's
  address: with `--trusted-proxy <the proxy's address>` (the shipped unit sets `127.0.0.1`, where
  Caddy connects from) the till's own address is taken from the proxy's `X-Forwarded-For`, so one
  till's wrong tokens delay only that till. Without it, wrong tokens sent through the proxy delay new
  sign-ins for every till; tills already signed in are not affected either way.
- **The wallet's credential.** `ltr-walletd` has a single credential with every right (its cookie, written
  anew at each start): it has no users limited to some methods. The POS server therefore holds
  a credential that could also spend, reveal the recovery words or stop the wallet service, and it is
  the server's allowlist that keeps tills to `createinvoice` and `getinvoice`. Whoever can run code as
  the POS server's user, or read the cookie, has the whole wallet. Run it on the wallet service's
  machine under the wallet's own user (as `contrib/deploy/pos/lataris-pos.service` does), keep nothing
  else on that account, and move received coins out of the shop's wallet regularly
  (docs/KNOWN_ISSUES.md).

Errors are reported without internals: the wallet's own JSON-RPC errors pass through (for example -18,
no wallet loaded); an unreachable wallet, refused credentials or an unreadable cookie file give a 502
with a fixed message, and the detail goes to the server's log.

## A shop's server, over HTTPS
A till that is a tablet or another computer reaches the server over the shop's network. Over plain HTTP
the access token and the session cookie cross that network readable by anyone on it, and a browser does
not install the point of sale as an app. So the kit in `contrib/deploy/pos/` puts Caddy in front, on the
same machine, holding a certificate for the name the tills open; the server stays on loopback.

**The server under systemd** (`contrib/deploy/pos/lataris-pos.service`). It needs Node 22 or later (Debian
12's own `nodejs` is older: install Node from nodejs.org or NodeSource), the built server and page, and the
shop's wallet service on the same machine:
```sh
scripts/heavy.sh pnpm --filter '@ltr/pos...' build
sudo install -d /opt/lataris-pos/server /opt/lataris-pos/node_modules/@ltr/sdk
sudo cp -R apps/pos/server/dist /opt/lataris-pos/server/ && sudo cp -R apps/pos/dist /opt/lataris-pos/
sudo cp -R packages/sdk/package.json packages/sdk/dist /opt/lataris-pos/node_modules/@ltr/sdk/
printf '{"type":"module","private":true}\n' | sudo tee /opt/lataris-pos/package.json >/dev/null
sudo install -d -m 0700 /etc/lataris-pos
sudo sh -c 'umask 077; printf "LTR_POS_ACCESS_TOKEN=%s\n" "$(openssl rand -hex 32)" > /etc/lataris-pos/pos.env'
sudo install -m 0644 contrib/deploy/pos/lataris-pos.service /etc/systemd/system/
sudo systemctl edit lataris-pos      # the till's name (--public-url), the network, the wallet's cookie
sudo systemctl enable --now lataris-pos
```
The unit runs the server as the wallet service's user (`lataris-shop` in the example) so it can read the
wallet's cookie, on loopback (127.0.0.1:47438 on testnet), with the till's address as `--public-url`
(`https://till.shop.example.com/` in the example: change it to the shop's name) and Caddy's loopback
address as `--trusted-proxy`; the token reaches it from
the root-only `/etc/lataris-pos/pos.env`. It is hardened like the node's units, except
`MemoryDenyWriteExecute`, which Node's compiler cannot run under.

**TLS for the tills.** Two ways, each a Caddyfile in `contrib/deploy/pos/`; put it at `/etc/caddy/Caddyfile`
(Caddy from caddyserver.com's Debian repository) and give the POS server the same name as
`--public-url https://<name>/`:
- **A name in a domain the shop controls, with a DNS challenge** (`Caddyfile.dns`). For example
  `till.shop.example.com`, resolving on the shop's network only (the router's DNS, or each till's hosts
  file) to this machine. The certificate authority checks a TXT record that Caddy writes through the DNS
  provider's API, so the machine needs no port open to the internet, and every device already trusts the
  certificate. Caddy needs the provider's module (`caddy add-package github.com/caddy-dns/<provider>`) and
  an API token for that zone in its environment (`systemctl edit caddy`: `Environment=…`).
- **Caddy's own certificate authority** (`Caddyfile.local-ca`), for a name such as `till.lan` with no
  domain at all. Caddy makes a root certificate (`/var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt`);
  each till trusts it once: on iOS and iPadOS open the file (AirDrop or mail), install the profile in
  Settings, then turn on full trust for it in Settings → General → About → Certificate Trust Settings; on
  Android, Settings → Security → Encryption & credentials → Install a certificate → CA certificate; on a
  computer, the system's certificate store (Keychain Access on macOS, `certlm.msc` on Windows,
  `update-ca-certificates` on Debian; Firefox has its own). Keep that root certificate's private key on
  the shop's machine only: whoever has it can pass for any site to those tills.

Open only port 443 on the shop's machine, to the shop's network.

**The link the tills open.** With `--public-url https://<the till's name>/` the server prints that
`https://` link first on start, accepts the name as `--allow-host` would, and marks the session cookie
of a till signing in through it `Secure`. A till installs the point of sale as an app only over
`https://` (or on the machine's own loopback).

**Without Caddy.** The server can hold the certificate itself: `--tls-cert` and `--tls-key` with a
certificate for the name the tills open (from a DNS challenge, or from a certificate authority of the
shop's own that each till trusts, as above), `--host` the machine's address on the shop's network,
`--allow-nonloopback`, and the name as `--allow-host`. Every session cookie is then `Secure`. The server
reads the files at start: restart it after each renewal.

**Installing the app on a till and signing in.** Open `https://<the till's name>/` in the till's browser
and install it (Chrome and Edge: the install icon in the address bar or "Install app" in the menu; Safari
on iOS and iPadOS: Share → Add to Home Screen). Then open the installed app and sign in there: on the
sign-in screen paste the token, or the whole `https://<name>/#token=<token>` link. An app added to the
Home Screen on iOS keeps its own storage apart from Safari, so a sign-in in Safari does not carry over;
Chrome's and Edge's installed apps share the browser's. A signed-in till stays signed in for 8 idle hours
and across reloads, not across a server restart (sessions are in memory): after one, sign in again the
same way. To change the token, write a new one to `/etc/lataris-pos/pos.env`, restart `lataris-pos`, and
sign each till in again.

`contrib/deploy/check.sh` checks these files: `caddy validate` accepts `Caddyfile.local-ca`; `Caddyfile.dns`
fails only for the missing DNS module, as it does on any standard build; `systemd-analyze verify` accepts
the unit. The setup has not been run on a shop's machine, and no till has been set up with either
certificate yet. The staging rehearsal (contrib/deploy/README.md, "Staging: the rehearsal on one machine")
runs the server behind Caddy with its own CA and takes a payment through it.

## Tests

| Command | What |
|---|---|
| `pnpm --filter @ltr/pos typecheck` | the app, the e2e and the server (strict, `exactOptionalPropertyTypes` on the server) |
| `pnpm --filter @ltr/pos test` | Vitest: the keypad, what the till shows for each status (an overpayment counted in blocks only; an invoice it can no longer follow), the server's settings (the token needed with `--allow-host`; a wildcard address needs one; `testnet` read as devnet; no plain HTTP to the network without `--insecure-lan`, and its warning; tokens made by hand refused, random ones of the shortest length taken), the wait after wrong tokens (per address and IPv6 /64, doubling to 15 minutes, a bounded table; per till behind a `--trusted-proxy`, whose `X-Forwarded-For` is ignored from any other address), and the server over real HTTP with a stand-in wallet service (each refusal above; the session cookie `Secure` through the `--public-url` address or over its own TLS, which needs `openssl` to make a test certificate, and not over plain http) |
| `scripts/heavy.sh pnpm --filter @ltr/pos e2e` | Playwright against real processes (`e2e/setup.ts`): `latarisd` on regtest, two `ltr-walletd` (the shop's and a customer's) and three POS servers (one with an access token), plus one the test stops and starts again. A sale paid exactly (seen, then in a block, then the receipt), an underpaid sale and asking for the rest, an invoice that expires, a reload reopening a sale and a server restart in the middle of one (the till says it can no longer follow the invoice, which the customer then pays), the server refusing other methods, a page on another origin unable to make an invoice (checked in the shop's wallet), no console errors (the CSP included), axe (WCAG 2.2 A/AA) on every screen, and the keypad and invoice at phone size and in the dark scheme |

The e2e needs `target/debug/latarisd` and `target/debug/ltr-walletd` (`scripts/heavy.sh cargo build -p
latarisd -p ltr-walletd`) and the built app and server.

Not done: no printer integration beyond the browser's print dialog; no fiat prices or exchange rates;
the server keeps its invoice list and sessions in memory only.
