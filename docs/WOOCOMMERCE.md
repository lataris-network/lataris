# WooCommerce: `plugins/woocommerce/lataris-pay`

Lataris Pay adds "LTR (Lataris)" as a payment method to a WooCommerce shop. It works with the shop's own
`ltr-walletd`: each order gets one payment request (an invoice, docs/WALLET.md "Payment requests") for the
exact amount on an address used for that order alone, and the order counts as paid only when the wallet
service reports the payment in blocks with enough confirmations and enough of the network's work on top.
The main network is live and its coins may have value: try the shop on regtest or the testnet first.

```
customer's browser ──▶ WordPress + WooCommerce + Lataris Pay ──cookie auth──▶ ltr-walletd ──▶ latarisd
                         calls only: createinvoice, getinvoice,         │
                         gettransaction, getwalletinfo,                 │ webhooks (signed)
                         getwebhookinfo, getwebhooksecret   ◀───────────┘
```

The plugin folder is licensed **GPLv2 or later** (its own `LICENSE` file), as WordPress plugins are; the
rest of this repository is under the MIT License.

## Requirements

- WordPress 6.7 or later, WooCommerce 8.5 or later (the plugin does not start on an older WooCommerce and says so on the admin pages), PHP 8.1
  or later on a 64-bit system (amounts are 64-bit integers; the plugin does not start on a 32-bit PHP).
- `ltr-walletd` on the same network as the shop, reachable from the web server.
- WooCommerce's scheduled actions running (Action Scheduler, part of WooCommerce: WP-Cron or a system cron).

## The shop's wallet: use a watch-only wallet

`ltr-walletd` has **one credential**, its cookie, and that credential has **every right**: making invoices, but also spending while the wallet is unlocked,
stopping the service and the rest of the API (docs/POS.md, "The wallet's credential"). There is no
credential limited to invoices. Whoever reads the credential from the shop's database or configuration
has those rights.

So connect the shop to a **watch-only wallet**. It holds public keys only: it makes invoices and sees
payments, and it cannot spend, because it has no keys to spend with. Make it from a wallet kept elsewhere
(docs/WALLET.md, "Offline signing (watch-only online, keys offline)"):

```sh
# On the machine that holds the shop's real wallet (or its offline signer): 1,000 keys per chain.
ltr-wallet-cli --network main --walletdir ~/shop-keys export-watch > shop-watch.json
# On the shop's server: a wallet service with no wallet yet and webhooks on, then the keys.
ltr-walletd --network main --webhook-url https://shop.example.com/wp-json/lataris-pay/v1/webhook &
ltr-wallet-cli --network main call createwatchonly - < shop-watch.json
```

The new wallet scans the chain first and makes no invoice until that is done (`getwalletinfo` shows
`rescanning: false`): an address of these keys that was paid earlier must not be given to a new order.

Payments to the shop's addresses arrive in the real wallet, which spends them; the watch-only copy on the
server only watches. When it runs low on unused keys, `getwalletinfo` warns, and `importwatchkeys` adds a
later export. Even watch-only, the credential can read every invoice and its label, stop the service, and
add watch keys (which decides the next address handed out): keep the database and the cookie file to the
web server's own user. A credential stored on the connection page ("store a credential here") is kept in
clear in the WordPress database (`wp_options`), so it is in every database backup too; reading the cookie
file each time keeps it out of the database, and the cookie changes each time `ltr-walletd` restarts. Plain
`http://` to a private network address carries the credential in clear across that network: use it only on
a network you trust, or put TLS in front of the wallet service. "Check the connection" on the plugin's connection page says whether the wallet it
reaches is watch-only.

## Install

1. Build the zip: `plugins/woocommerce/build.sh` writes `plugins/woocommerce/dist/lataris-pay-<version>.zip`
   (the same bytes for the same sources: sorted entries, fixed times; its SHA-256 is printed).
2. In WordPress, Plugins > Add New > Upload Plugin, choose the zip, activate it. WooCommerce must be active.

## Connect

WooCommerce > Lataris connection (administrators only; on a WordPress multisite network, network
administrators only, since every site of the network shares the server the wallet service's credential
lives on):

| Setting | What to enter |
|---|---|
| Wallet service URL | where `ltr-walletd` answers: `http://127.0.0.1:47334/` on main (47434 testnet, 47534 regtest) when it runs on the same computer. Only `http://` or `https://`, a host and an optional port, nothing after it. Plain `http://` is accepted only for loopback or a private network address (10/8, 172.16/12, 192.168/16, fc00::/7, link-local); any other address must be `https://`, for example behind a TLS reverse proxy on the wallet's machine. For a host name other than `127.0.0.1`, `localhost` or `[::1]`, start `ltr-walletd` with `--allow-host <name>` |
| Network | the wallet service's network: Main network, Test network (`devnet`) or Local test network (regtest). Orders are refused when they differ ("Check the connection" says so). While orders are still watched, the page lists them and saves a change of network only when you tick "Change the network anyway"; each such order then gets a note and is not checked until the network is set back (its payment request is in the other network's wallet) |
| Credential | **Read the cookie file each time** (recommended): the full path of the wallet folder's `.cookie` (by default `~/.lataris/main/wallet/.cookie` of the user running `ltr-walletd`, written out in full, for example `/home/lataris/.lataris/main/wallet/.cookie`). The cookie changes every time `ltr-walletd` starts, and reading the file each time follows it. The web server's user must be able to read the file (`ltr-walletd` writes it with mode 0600: run both as one user, or give the web server's user read access to that one file). This mode is accepted only with a wallet service on the same computer (`127.0.0.1`, `[::1]` or `localhost`), so the cookie never leaves the server; the plugin reads only a file named `.cookie`, of at most 256 bytes, that holds `__cookie__:` and 64 hex digits, and sends nothing when the file looks otherwise. Or **store a credential here**: paste the cookie's whole line (`__cookie__:…`); it stops working when `ltr-walletd` restarts, until you paste the new one |
| Webhook secret | click "Fetch the webhook secret from the wallet service", or paste the 64 characters of `ltr-wallet-cli invoice webhook-secret` |

The credential and the webhook secret are write-only: the page says whether one is stored, never what it
is; they are not logged and not sent to any browser. Leave a field empty to keep what is stored; tick
"Forget" to remove it.

Start `ltr-walletd` with the webhook URL the page shows (`https://<shop>/wp-json/lataris-pay/v1/webhook`;
with plain permalinks, `https://<shop>/?rest_route=/lataris-pay/v1/webhook`). Add `--webhook-allow-private`
when the shop is on the same computer or a private network. Then click "Check the connection": it reaches
the service, compares the network, says whether the wallet is watch-only and whether webhooks are on.

## Payment settings

WooCommerce > Settings > Payments > LTR (Lataris):

| Setting | Default | |
|---|---|---|
| Enable | off | the method is offered only when enabled, connected, and the shop currency is LTR or a rate is set |
| Title, Description | "Pay with LTR" | what the customer sees at checkout |
| Fixed rate | none | only when the shop currency is not LTR: how much of the shop currency 1 LTR is worth, a decimal number above zero with at most 8 decimals (`0.25`). The rate is stated in the shop currency at the time it is saved (the settings page names it), applied when the order is placed and stored on the order; never fetched from anywhere. **It is used only for orders in that currency**: with a currency switcher (multi-currency plugins), an order an administrator makes in another currency, or after the shop's base currency changes, payment in LTR is not offered and such orders are refused. After changing the base currency, enter the rate again |
| When an order counts as paid | Everyday orders | the level of the confirmation meter (below) |
| Time to pay | 60 minutes | 10 minutes to a day; the invoice's `expires_in`. A filter, `lataris_pay_invoice_expiry`, can set any value the wallet accepts. **Stock**: WooCommerce reduces stock when the order goes on hold at checkout, so an unpaid order keeps its items reserved until the time to pay ends; the first check after that (within about a minute) cancels it and WooCommerce puts the stock back. Anyone can place such orders, as with bank transfer: for scarce items, set a short time to pay. WooCommerce's own "Hold stock (minutes)" setting applies to pending orders only, not to these on-hold orders. If the wallet service cannot be read when the time ends, or has no node, is behind its node or is scanning the chain, the order waits until it can: the plugin never cancels an order without reading its payment request from a wallet at its node's tip |

**The shop currency LTR.** The plugin adds "Lataris (LTR)" to WooCommerce's currencies (WooCommerce >
Settings > General). WooCommerce shows prices with its own number of decimals (2 by default); set up to
8 if prices need them. A total finer than one unit (0.00000001 LTR) is refused at checkout.

**Amounts.** All arithmetic is in integer units (1 LTR = 100,000,000 units) through the plugin's own
decimal parser, which refuses anything malformed; no floating point is used for money. With a fixed rate,
the amount in LTR is the shop total divided by the rate, **rounded up** to the unit, never down: the shop
never asks for less than the total is worth at the rate. An order of less than 0.00005 LTR (the wallet's
dust limit) cannot be paid in LTR.

## What the customer sees

After placing the order, on the order-received page and on the order's page in their account:

- the exact amount and the address, both selectable as text;
- a QR code of the payment link (`lataris:<address>?amount=<amount>`), drawn by the plugin itself (no
  outside service), and a button "Open in your wallet" with the same link;
- the time by which to pay;
- the state, which updates by itself: the page asks the shop (never anyone else) every 10 seconds, and the
  shop reads the wallet service at most every 15 seconds per order.

| State | Message (shortened) |
|---|---|
| waiting | Waiting for your payment. Send exactly the amount below… |
| seen | Your payment has been seen. The order is confirmed once the payment is in a block… |
| confirming | Your payment is in a block and is being confirmed: 1 of 10 confirmations. |
| underpaid | Part of the payment has arrived: … Please send the remaining … to the same address. (The QR code and amount then ask for the rest.) |
| paid | Your payment is confirmed. Thank you. |
| expired | The time to pay has run out, so the order was cancelled. If you sent a payment, please contact the shop. |
| review | The shop is reviewing this payment and will contact you. (Money that completed the amount after the time to pay, payments that left the chain, underpayments still short when the time ran out, orders edited after their payment request.) |

The "order on hold" email WooCommerce sends while the payment is awaited carries the amount, the address
and the time as text. No other email carries them: the plugin records that the order is paid before
WooCommerce sends the paid order's email, so that email never asks the customer to pay, and an on-hold
email sent for a paid order (after a reorganisation) gives no payment details either.
Both the classic checkout and the block checkout offer the method; the block checkout places the order
through the same server code.

## When an order counts as paid, and why

The plugin decides from what it reads from the wallet service itself, every time. A webhook only tells it
when to look: its signature and timestamp are checked first (HMAC-SHA256, compared in constant time,
within 5 minutes), an event id seen before is not acted on again, and then the plugin reads the invoice
with `getinvoice` before it acts. Nothing in a webhook's body is trusted. A scheduled check reads every
open order once a minute, so a lost webhook only delays an order.

An order counts as **paid** when all of these hold:

1. The invoice the wallet returns is the order's: the same number, address and amount (invoice numbers
   start again after a wallet restore, so the number alone is not enough).
2. Its status is `paid` or `overpaid`: payments **in blocks** make up at least the amount. A payment that is
   only in the mempool never counts.
3. **The amount was reached in time**: the payments in blocks that the wallet first saw *before* the
   payment request expired make up the amount on their own. Money that completes the amount after the
   expiry is never counted automatically, whatever was paid before (a small part in time and the rest
   days later is held for you, not credited at the old rate).
4. The plugin first found that amount in blocks no later than an hour after the expiry, so a payment sent
   in time with too low a fee cannot be kept unconfirmed as an option on the rate.
5. The payments that make up the amount (the deepest first) each have, by `gettransaction`, at least the
   level's confirmations and at least the level's seconds of the network's work on top (the confirmation
   meter, ADR 0011, docs/EXCHANGES.md "When to credit a deposit": by work and by confirmations, whichever
   is later).

"First seen" is the wallet's own record of when a payment reached it (`gettransaction`'s `time`): its own
clock when the payment arrived in its mempool, which the customer cannot set, or, for a payment it first
saw in a block, that block's time. The plugin uses it rather than the time of the block that confirmed the
payment because a customer who sent the payment before the expiry has paid in time even if the block came
later (rule 4 bounds how much later), and because block times are set by miners within consensus limits.
The wallet service's own `late` flag means "every payment was first seen at or after the expiry"; it is
false as soon as any part came in time, so the plugin applies its own rule above instead.

**The work window, against docs/EXCHANGES.md.** The seconds of work come from the wallet service
(`gettransaction`'s `work`, the same figure as `gettransactionwork`), which measures the network's recent
rate over the last **120 blocks** (about two hours on main), from the tip's own time. docs/EXCHANGES.md
proposes a longer window (1,440 blocks, about a day, timed by the median time past), so that a burst of
blocks or a tip timestamped ahead (up to two hours, consensus allows) cannot make the work on top look
larger. The plugin does not follow that proposal: the wallet service's credential reaches only the wallet's
own methods, which give the 120-block figure, and the plugin adds no second connection to the node. The
difference is bounded because the confirmation count is always required as well (whichever is later), and
the count does not depend on the rate; it matters most for the large level. As docs/EXCHANGES.md says,
neither figure shows a weaker network, there is no absolute floor of work yet, and for large orders a look in
your own node or wallet before shipping is the safe practice.

| Level | Work on top | Confirmations on main / testnet / regtest |
|---|---|---|
| Small orders | about 1 minute (60 s) | 1 / 2 / 1 |
| Everyday orders (default) | about 10 minutes (600 s) | 10 / 20 / 1 |
| Large orders | about 1 hour (3,600 s) | 60 / 120 / 6 |

On regtest the work check asks only for a block on top (regtest's work figures are not meaningful). No
level is final: docs/EXCHANGES.md has no absolute floor for large amounts, so for very large orders wait
longer by hand before shipping.

| Case | What happens to the order |
|---|---|
| Invoice made | on hold (stock reduced), "Payment request … made" note |
| Payment seen, not in a block | stays on hold, note |
| Exact payment, rule met | paid (Processing, or Completed for virtual downloadable orders, as WooCommerce decides), transaction id recorded; WooCommerce's "payment complete" runs once for the order, ever |
| Two or more payments that together make the amount | paid when every one of them meets the rule |
| Overpayment | paid, and a note with the difference to refund by hand if needed |
| Underpayment (in blocks) | on hold, note; the customer is asked for the rest; paid when the rest arrives and meets the rule |
| No payment by the time to pay | cancelled (stock restored) |
| A payment was on its way and is missing at a check after the time to pay | stays on hold, note; cancelled only when the next check, a minute later, finds nothing either: on its way into a block a payment can be missing for a moment |
| Payment after the time to pay | on hold for the merchant, note; never paid automatically, even if it was a cancelled order |
| Part paid in time, the rest after the time to pay | on hold for the merchant, note; never paid automatically |
| Paid in time, but in a block only more than an hour after the time to pay | on hold for the merchant, note |
| The order was edited after its payment request (its total changed) | on hold for the merchant when the payment meets the rule, note; never paid at the old amount |
| Two orders hold the same payment request (an order copied with its details) | the order checked is put on hold, note "Do not ship", and is no longer checked |
| More than 25 payments to one request | on hold for the merchant, note (the plugin reads at most 25) |
| A payment leaves the chain before the rule was met | stays on hold, note |
| A payment that paid the order leaves the chain afterwards (a reorganisation) | **on hold**, note "Do not ship"; back to its paid status (with a note, without a second "payment complete": no second paid date, stock change or email) once that payment is back in a block with the level's confirmations and work |
| More money to a paid order's address later (anyone can send some) | a note for the merchant only: the order is never put on hold, re-opened or completed again for it; only the payments that paid the order are read from then on |
| The payment that paid the order is in a newer block after a reorganisation, with fewer confirmations | nothing: it is still in the chain, and the order stays paid |
| Wallet service unreachable at checkout | the customer reads "Payment in LTR is not available right now…", the order gets a note and no invoice, and stays as WooCommerce left it (pending); the customer can choose another method |
| Wallet service unreachable later | nothing changes; the next webhook retry or scheduled check tries again |
| The wallet scans the chain again (`rescan`, or a restore), is behind its node, or cannot reach it | the order keeps its last known state, without a note: it is not put on hold, cancelled or reopened, although the wallet calls its payments unconfirmed until it has read their blocks again. The plugin asks `getwalletinfo` (`rescanning`, `restore_scanning`, `synced_height`, `node_height`, `sync_error`) before every such change and looks again every five minutes until the wallet is at its node's tip; only then does what the wallet says count. A payment that arrives meanwhile still pays its order |
| Status changed by hand | the plugin never overrides it: it changes an order's status only while the order still has the status the plugin last set, and otherwise adds notes |

An order has at most one invoice. A paid order is watched for a day afterwards, a cancelled or held one for
7 days; after that the plugin stops reading its invoice.

**Refunds** are made by hand: send the coins from your wallet, then record the refund in WooCommerce. The
plugin never sends coins and offers no automatic refund.

## What the plugin never does

- It never connects to anything but the wallet service at the URL set by an administrator: no price feed,
  no QR code service, no fonts, scripts or tracking from elsewhere.
- It never holds keys or recovery words and never calls a method that spends: its client allows only
  `createinvoice`, `getinvoice`, `gettransaction`, `getwalletinfo`, `getwebhookinfo` and
  `getwebhooksecret`.
- It never prints, logs or sends to a browser the credential or the webhook secret.
- It never sends the credential through a proxy. If wp-config.php sets `WP_PROXY_HOST`, WordPress sends
  outgoing requests through that proxy; the plugin's request to the wallet service is made direct
  (through the `pre_http_send_through_proxy` filter, for the wallet's URL only and only while that
  request runs), so the wallet service must be reachable from the shop's server without the proxy.
- It never marks an order paid from a webhook's claims, from a payment that is not in a block, or from a
  late payment.

On uninstall (deleting the plugin, not deactivating it) it removes its settings (with the credential and the
secret), its webhook records, locks and scheduled check. Orders keep their payment details: they are the
shop's records.

## Troubleshooting

| Symptom | Check |
|---|---|
| The method is not offered at checkout | enabled? connection saved? shop currency LTR, or a fixed rate set? |
| "Payment in LTR is not available right now" | "Check the connection"; the order notes and WooCommerce > Status > Logs (source `lataris-pay`) say why: unreachable, refused credential (a stored cookie after a restart), unreadable cookie file, another network |
| Orders stay "seen" or "confirming" | normal until the level's confirmations and work are reached (about 10 minutes for Everyday on main). Check that blocks are being found and that the node is synced |
| Orders update only once a minute | webhooks are off or failing: "Check the connection" shows whether they are on; `ltr-wallet-cli invoice webhooks` shows delivery; the webhook secret must match (fetch it again after replacing `webhook.secret`) |
| Orders never update | WooCommerce > Status > Scheduled Actions, group `lataris-pay`: the action `lataris_pay_sweep` must run every minute (WP-Cron needs visits, or a system cron calling `wp-cron.php` or `wp action-scheduler run`) |
| Webhooks answered 401 | the stored webhook secret is not the wallet's |
| Webhooks answered 400 `stale` | the shop's and the wallet service's clocks differ by more than 5 minutes |
| Webhooks answered 503 | the wallet service could not be read back at that moment; it retries |
| `ltr-walletd` refuses the webhook URL | add `--webhook-allow-private` for a shop on loopback or a private network |
| 421 from the wallet service | start `ltr-walletd` with `--allow-host <the host name in the URL>` |

## Development

```sh
php plugins/woocommerce/lataris-pay/tests/run.php     # the tests: plain PHP 8.1+, no WordPress needed
php plugins/woocommerce/tools/make-pot.php            # languages/lataris-pay.pot after changing a string
php plugins/woocommerce/tools/make-mo.php             # the .mo files from the .po files after changing a translation
plugins/woocommerce/build.sh                          # the installable zip
```

The money and protocol logic (`src/Core`: amounts, the rate conversion, addresses and payment links on the
shared vectors in `packages/sdk/vectors/wal8.json`, webhook verification with vectors matching
`bins/ltr-walletd/src/webhook.rs`, the wallet client, the rule for paid, the QR encoder) uses no WordPress
function and is tested directly; the WordPress layer (`src/WP`) is tested on in-memory stand-ins for
WordPress and WooCommerce. `.github/workflows/woocommerce.yml` (by hand) runs the tests, builds the zip
twice and compares it, and runs `plugins/woocommerce/tools/ci-e2e.sh`: real WordPress, WooCommerce and
WP-CLI images against regtest `latarisd` and `ltr-walletd` built from this repository, once with WooCommerce's
order tables (HPOS) and once with the posts table, with a proxy set in wp-config.php throughout; it fetches
the customer's order page with the order key and the admin pages after a real login, and captures the
emails. It does not cover the classic checkout form, the pay-for-order
page, a browser opening the payment box, or the main network's seconds-of-work rule (on regtest the seconds
are not required). One text domain,
`lataris-pay`, with English source strings, a `.pot` file and a `.po` and `.mo` for each language.

The plugin comes in English, Arabic, German, Spanish, French, Italian, Japanese, Korean, Brazilian
Portuguese, Russian, Albanian, Turkish and Simplified Chinese, and WordPress shows it in the language set for the site or the user.
