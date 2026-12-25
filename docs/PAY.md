# The pay page

The pay page is a checkout page a customer opens from a shop's link to pay one order in LTR. It shows the
amount, the address, the `lataris:` payment link (as a QR code) and the time left to pay, and follows the
payment live: waiting, seen in the mempool, confirmed. It is served by the shop's own wallet service,
`ltr-walletd`, on a second listener that is off unless `--pay-bind` is given, and it is built to face the
internet from a **watch-only wallet**.

The shop learns that an order is paid from the signed invoice webhook, never from the page: see "When to ship".

```
customer ──HTTPS──▶ reverse proxy (TLS) ──HTTP, loopback──▶ ltr-walletd pay listener ──▶ watch-only wallet
                                                                     │
shop server ── signs links with the pay key            webhook ◀─────┘ (invoice paid, signed)
```

## What the listener can do

It has its own router and reaches exactly two things in the wallet:

- **make an invoice**, only for a link signed with the shop's pay key, within the limits below;
- **show one invoice's state**, to whoever holds that invoice's page token.

No JSON-RPC method, browser session, API cookie or password works on it, and nothing on it reads a balance,
an address list, the history or any other invoice. It never unlocks the wallet. The main wallet API keeps
its own address and rules ([WALLET.md, "Security model"](WALLET.md)); the pay routes are not served there.

## Setting it up

1. **Export the public keys of the shop's wallet**, on the machine that holds its words (WALLET.md, "Offline signing"):
   ```sh
   ltr-wallet-cli --walletdir ~/shop-keys export-watch > keys.json
   ```
   The command opens the wallet itself, so it is refused while `ltr-walletd` runs on that directory: stop the service
   there first, or ask it instead with `ltr-wallet-cli --walletdir ~/shop-keys call exportwatchkeys > keys.json`.
2. **Start the service with the listener** on the server, on loopback, in a wallet directory without a wallet (the released
   programs carry the page; for a build of your own see "The page's files" below):
   ```sh
   ltr-walletd --pay-bind 127.0.0.1:47336 --pay-public-url https://pay.example.com \
     --pay-shop-name "Corner Café" --pay-return-url "https://shop.example/orders/{reference}" \
     --webhook-url-file /etc/lataris/webhook-url
   ```
   On first start it makes the pay key, `<walletdir>/pay.key` (64 hex characters, mode 0600; on Windows an
   owner-only ACL), unless `--pay-key-file` names another file. The shop's server needs this key to sign
   links; copy it there over a channel only you can read, and keep it out of web pages and repositories. Without
   `--webhook-url` or `--webhook-url-file` the service starts and warns in its log: nothing then tells the shop that an
   order is paid.
3. **Make the watch-only wallet** from the exported keys, with the service of step 2 running:
   ```sh
   ltr-wallet-cli call createwatchonly - < keys.json
   ```
   A watch-only wallet makes payment requests and sees payments but holds no key: whoever takes over the
   server cannot spend. Each invoice uses one address, so watch `getwalletinfo`'s `keys_left` and import more
   keys (`importwatchkeys`) before it runs out. Links are answered with "try again later" until there is a wallet.
   A shared (multisig) wallet makes no payment requests, so the listener cannot take orders with one.
4. **Put a reverse proxy with TLS in front.** The listener speaks plain HTTP and does not terminate TLS, as
   `ltr-explorer` does not ([EXPLORER.md, "Self-hosting a public explorer"](EXPLORER.md)): keep it on
   loopback and let the proxy hold the certificate. The listener's own headers must pass through unchanged,
   the long-poll requests (`/api/invoice/…?wait=…`, up to 25 s) must not be cut short, and the customer's
   address must reach it in `X-Forwarded-For` (it trusts that header only from a loopback connection and
   uses its last entry). Caddy:
   ```caddyfile
   pay.example.com {
   	reverse_proxy 127.0.0.1:47336
   	header Strict-Transport-Security "max-age=31536000"
   }
   ```
   nginx:
   ```nginx
   server {
       listen 443 ssl;
       server_name pay.example.com;
       location / {
           proxy_pass http://127.0.0.1:47336;
           proxy_set_header Host $host;
           proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
           proxy_read_timeout 60s;
       }
   }
   ```
   A request must name the public URL's host or a loopback name in `Host` (421 otherwise); the port of the URL's scheme
   (443 for `https`, 80 for `http`) may be there or not.

`--pay-bind` on an address that is not loopback (a container network) needs `--pay-allow-nonloopback`. A proxy
that reaches the listener from another address (another container) is trusted for `X-Forwarded-For` only when
named with `--pay-trusted-proxy` (an address, or a network such as `172.18.0.0/16`); without it, every customer
counts as the proxy, and 120 requests a minute from anyone hold back every page. If a CDN stands in front of the
proxy, the proxy must put the customer's address in `X-Forwarded-For` (nginx `real_ip_header`, Caddy
`trusted_proxies`), not the CDN's.

The proxy's access log holds page addresses (`/i/<token>`, `/api/invoice/<token>`), and a page token shows its
invoice's amount, address, state and reference to whoever holds it: keep that log private, or log without the
path.

### Options

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--pay-bind <addr:port>` | `LTR_WALLET_PAY_BIND` | off | turns the listener on; needs `--pay-public-url` |
| `--pay-public-url <url>` | `LTR_WALLET_PAY_PUBLIC_URL` | | the site's root as customers reach it (`https://pay.example.com`); its host is accepted in `Host`. The scheme's own port (`https://pay.example.com:443`) is left out, as browsers do |
| `--pay-key-file <path>` | `LTR_WALLET_PAY_KEY_FILE` | `<walletdir>/pay.key` | the pay key; made on first start when missing, narrowed to the owner when wider; must differ from the webhook secret |
| `--pay-shop-name <text>` | `LTR_WALLET_PAY_SHOP_NAME` | none | shown on the page (at most 64 characters) |
| `--pay-return-url <url>` | `LTR_WALLET_PAY_RETURN_URL` | none | the page's link back to the shop: https (http only to this computer); `{reference}` becomes the order's reference, percent-encoded |
| `--pay-frame-ancestor <origin>` | `LTR_WALLET_PAY_FRAME_ANCESTOR` | none | one https origin allowed to show the page in a frame; otherwise no site may |
| `--pay-max-open <n>` | `LTR_WALLET_PAY_MAX_OPEN` | 50 | open invoices the listener may have made at once |
| `--pay-invoices-per-minute <n>` | `LTR_WALLET_PAY_INVOICES_PER_MINUTE` | 10 | new invoices per minute |
| `--pay-max-connections <n>` | `LTR_WALLET_PAY_MAX_CONNECTIONS` | 64 | connections held at once; more wait to be accepted |
| `--pay-max-request-bytes <n>` | `LTR_WALLET_PAY_MAX_REQUEST_BYTES` | 4,096 | the longest request target (path and query); no request may carry a body |
| `--pay-allow-nonloopback` | | off | allows `--pay-bind` on an address that is not loopback |
| `--pay-trusted-proxy <addr[/prefix]>` | `LTR_WALLET_PAY_TRUSTED_PROXY` (comma-separated) | none | a reverse proxy on another address whose `X-Forwarded-For` is trusted, as a loopback proxy's is; repeatable |
| `--regtest-confirmations <n>` | | 1 | regtest only, for trying a shop's integration: the confirmations (1 to 100) that the page and the webhook's `confirmed` wait for; the service refuses to start with it on main and on the test network |

## When to ship

**Ship when the webhook first says `"confirmed": true`, for the order's own amount and in time.** The service then says
that the whole amount of the link (or more) is in blocks with `confirmations_needed` confirmations: 10 on main, about ten
minutes, the number the page waits for before it says "Paid.". `"status": "paid"` alone means one confirmation: the page
then still says "Waiting for more confirmations.". In doubt the order is held, and a person decides.

```python
NETWORK = "main"

def on_event(event):                    # after the signature and the id are checked: WALLET.md, "Webhooks"
    invoice = event["invoice"]
    reference, received = invoice["label"], invoice["received_units"]
    order = orders.get(reference)               # kept under every reference signed for it: "1042", "1042-2"
    if order is None or event["network"] != NETWORK:
        return                                  # not an order of this shop, or coins of a test network
    more = received > order.received.get(reference, 0)
    order.received[reference] = received        # what came for each reference, saved with the order
    if order.decided:
        if event["undone"]:
            order.hold("a payment was taken back")          # it may have been shipped: a person looks
        elif more:
            order.hold("one more payment came for it")      # it belongs to the customer: a person looks
        return                                  # later events say "confirmed" again
    if not event["confirmed"]:
        return                                  # not yet
    order.decided = True                        # saved together with the decision
    if invoice["amount_units"] != order.amount_units:
        order.hold("paid through a link for another amount")
    elif invoice["late"] or event["created"] > invoice["expires"] + 3600:
        order.hold("paid after the time to pay")
    elif sum(order.received.values()) > received:
        order.hold("paid through two of its links")
    else:
        order.ship()
```

- **A visit to the return URL proves nothing.** "Return to the shop" is a plain link that anyone can open at any time,
  and it is offered as soon as a payment is seen. The page behind it may thank the customer and show the order as the
  shop's own records have it; it must never mark an order paid.
- **Compare the amount.** `confirmed` is about the link that was paid, not about the order. When an order's amount changes,
  sign the new link with a new reference (`1042-2`) and keep the order under both: the older link can be opened and paid
  until it expires, and `amount_units` then differs from the order's own amount.
- **Decide once, at the first `confirmed` event.** `confirmed` is true again in every later event, such as the one at the
  meter's last step about an hour later, which must not be compared with the time to pay any more. The same change can
  also be told twice under two ids after an older copy of the wallet was started ("If the server is lost").
- **Hear of every further payment.** An order can be paid again after it was decided: through its other link, or once more
  to the same address. The example therefore keeps what came for each reference. When that grows for a decided order, by
  the whole amount or a part of it, the order is held again, and a person settles it with the customer.
  `received_units` counts a payment as soon as it is seen: send nothing back before that payment itself has
  `confirmations_needed` confirmations (`gettransaction`), since until then it can still be taken back.
- **An event can be given up on.** Each is tried 30 times, over about 20 hours (WALLET.md, "Webhooks"), then moved to
  `<walletdir>/webhooks/failed/` and not sent again. After the shop's server was away for so long,
  `ltr-wallet-cli invoice webhooks` shows how many were given up on. Go through the orders that are still open then, with
  `getinvoice` or `listinvoices` (the `label` is the reference), and decide each by the rule for a shop that polls, below.
- **Late payments are the shop's decision.** `late` is true when every payment came after the time to pay. An invoice paid
  in part in time and in full much later is not `late`, so the example also compares the event's time with `expires`.
- **Taken back.** `undone` before the order is decided needs no answer: no `confirmed` event has come yet. After it, the
  payment that was counted on is in no block any more, or in a newer one with fewer confirmations.
- `status: "overpaid"` counts as paid too: the shop settles the difference with the customer.
- For a high amount, decide as above and send the goods later: `meter.stage` becomes `large` after about an hour
  (WALLET.md, "Webhooks").
- A shop that polls instead of taking webhooks uses the same rule on `getinvoice`: `status` is `paid` or `overpaid`,
  `confirmations` is at least 10, and the amount and the time are compared as above. It goes on asking about every
  reference of a decided order until the last of its links has expired, and compares `received_units` with what it saw
  before: more is a further payment, less is one taken back.

## Payment links

A link opens `GET /pay` on the public URL:

```
https://pay.example.com/pay?v=1&units=150000000&ref=1042&exp=1767229200&text=Two%20coffees&sig=<64 hex>
```

| Field | Rule |
|---|---|
| `v` | `1` |
| `units` | the amount in units (1 LTR = 100,000,000 units), a whole number without leading zero, from 5,000 (the dust limit) to 21,000,000 LTR |
| `ref` | the shop's reference for the order, 1 to 64 letters, digits or `- _ . : / #` |
| `exp` | Unix seconds: the link works until then, and the invoice it makes must be paid by then; at most 30 days after the link is opened |
| `text` | optional, 1 to 100 characters without control or text-direction characters: shown on the page and kept as the invoice's message |
| `sig` | lower-case hex HMAC-SHA256, keyed with the pay key's 64 characters as text, of the message below |

The signed message is the domain string, a zero byte, then each of `units`, `ref`, `exp` and `text` (empty
when absent) as its UTF-8 length in four bytes, big-endian, followed by its bytes:

```
"lataris-pay-link-v1" 0x00 | len units | len ref | len exp | len text
```

The domain string and the separate key keep a link signature from ever passing as a webhook signature, and
the other way round. Values are percent-encoded in the query (`+` is read as a space, as `URLSearchParams`
writes it); a field missing, repeated or unknown is refused.

**What opening a link does.** The listener checks the form and lengths, then the signature (in constant
time), then the expiry and the amount. A link that fails any check gets a plain page that says why (403
for a bad or missing signature, 410 for an expired link, 400 otherwise) and nothing is made. A valid link
leads (303) to `/i/<token>`, the invoice's page:

- the first time a reference is seen, the wallet makes an invoice for it, labelled with the reference (so the
  webhook's `invoice.label` names the order), with the link's text as its message and its expiry as the time
  to pay;
- every later opening of a link with the same reference, the same amount and the same text leads to the
  same invoice, however often it is opened (a chat or mail program that fetches the link to show it changes
  nothing); a later expiry is accepted for it, but the invoice keeps its first time to pay;
- a link with the same reference and another amount or text is refused (409), in the customer's language: the first of
  them that is opened decides. To ask again for an order, or for another amount, use a new reference (`1042-2`).

A link that has expired (410), one that comes while no payment can be taken (503), and one past a limit of requests (429)
are answered in the customer's language too. A link that was changed or was never signed by the shop is refused in
English, as is every request that no link leads to.

Give links a short expiry, an hour or less: a link that is still valid can be opened and paid for its own amount, also
after the order has changed.

The listener keeps each reference's invoice number, address and page token in `<walletdir>/pay/links.json`
(mode 0600). A record is dropped 30 days after the last expiry of its links, when no link seen for it can
be opened again. Links are opened one at a time, so a link opened by many at once still makes one invoice and
the limits hold. The record is written before its invoice is made and again after: if the service stops in
between, the next opening of the link finds the invoice made for it rather than make a second one. The listener marks
the invoices it makes in the wallet database, and finds only those: an invoice made by hand (`createinvoice`) with the
same label is never taken for an order's.

**Signing an old reference again.** One reference is one invoice for as long as the wallet has its database, also after
its record in `links.json` was dropped or that file was lost. A link signed again for it, with the same amount and
text, leads to the same invoice as it stands: "Paid." if it was paid, "expired" if it was not. It never makes a second
invoice that asks for the money again; another amount or text is refused (409). After a restore from the words the
wallet knows no earlier order: never sign a link again for an order that is paid, and use a new reference to ask again.

### Making links

TypeScript (`@ltr/sdk`, on the shop's server; it refuses to run in a browser):
```ts
import { signPayLink } from "@ltr/sdk";

const url = await signPayLink({
  baseUrl: "https://pay.example.com",
  key: process.env.LATARIS_PAY_KEY!,          // the 64 characters of pay.key
  amount: "1.5",                              // LTR as a decimal string, or bigint units
  reference: "1042",
  expires: new Date(Date.now() + 60 * 60 * 1000),
  text: "Two coffees",
});
```

Python 3 (the same bytes in any language):
```python
import hashlib, hmac, struct, time
from urllib.parse import quote

def pay_link(base, key, units, reference, expires, text=None):
    msg = b"lataris-pay-link-v1\x00"
    for field in (str(units), reference, str(expires), text or ""):
        b = field.encode()
        msg += struct.pack(">I", len(b)) + b
    sig = hmac.new(key.encode(), msg, hashlib.sha256).hexdigest()
    q = f"v=1&units={units}&ref={quote(reference, safe='')}&exp={expires}"
    if text:
        q += "&text=" + quote(text, safe="")
    return f"{base}/pay?{q}&sig={sig}"

print(pay_link("https://pay.example.com", open("pay.key").read().strip(), 150_000_000, "1042", int(time.time()) + 3600))
```

The command line (on the server, from the key file; nothing is sent, and the link is checked as the listener
checks it):
```sh
ltr-wallet-cli invoice pay-link --base-url https://pay.example.com --amount 1.5 --reference 1042 \
  --expires-in 3600 --text "Two coffees"           # --key-file <path>: default <walletdir>/pay.key
```

`packages/sdk/vectors/pay-link.json` holds known answers that the SDK's tests and the wallet service's tests
both run; check an implementation of your own against them.

## What the customer sees

One column on a phone, two on a wide screen (the order and where it stands beside how to pay), light or dark with the
device's setting, in the customer's language (thirteen, with a menu; Arabic from right to left):

- **What is asked for**: "Payment to" and the shop's name, the exact amount in LTR (every decimal, never rounded),
  the shop's reference and the link's text. On a test network the page says which one it is.
- **Where it stands**: one sentence, read out by screen readers when it changes, and the time left to pay, counted
  on the wallet service's clock rather than the customer's.
- **How to pay**: a large QR code, black on white in both colour schemes, the address in groups of four, buttons that
  copy the address and the amount, and a button that opens the payment in a wallet on the same device.

| State | The page says | It still asks for money |
|---|---|---|
| `waiting` | "Waiting for your payment." and the time left | yes |
| `waiting` or `underpaid`, with `dropped` | "A payment was seen, but it is no longer on the network. The shop has not received it. Look in your wallet before you pay again." | only after a click on "Show how to pay" |
| `mempool` | "Payment seen. Waiting for confirmation." | only for a part that is missing |
| `confirming` | "Payment received. Waiting for more confirmations." and how many of how many | no |
| `confirmed` | "Paid." | no |
| `confirmed` or `overpaid`, with `late` | "Payment received after the time to pay had ended. The shop decides whether to accept it." | no |
| `underpaid` | what arrived and what is missing | for the missing part, while there is time: the QR code, the link and "Copy amount" then hold that part only |
| `overpaid` | as `confirming`, then "Paid.", with what arrived and "Ask the shop about the difference." | no |
| `expired` | "This payment request has expired. Do not pay to this address any more." | no |
| any state the page does not know | "This payment cannot be shown. Ask the shop." | no: neither code, address nor link |
| no answer about the state (503 `unavailable`) with something still to pay | "This page cannot check the payment right now. Trying again. If you have already paid, do not pay again." | no |

The code and the address disappear as soon as the whole amount is on its way, so nobody pays twice, and when the time
is over, even if the connection is lost. When a payment first arrives after the time to pay, the page says so and that
the shop decides whether to accept it; it goes on asking for an hour after the expiry, so a payment sent in the last
moment is still shown. Once there is nothing left to pay, a link leads back to the shop (`--pay-return-url`). The page
loads nothing from another site, keeps nothing but the chosen language, and says at its foot that it is served by the
shop's own wallet service and that payments go directly to the shop. A page that cannot reach the service keeps the last
state on screen for a while ("Nothing old asks for money"), says that it cannot check the payment, and tries again.

**A payment that disappears.** A payment seen in the mempool can be gone again: its sender took it back, it was replaced,
or a reorganisation made it invalid. The customer may well believe that they have paid. The page then does not go back to
"Waiting for your payment.": it says that the shop has not received the payment and to look in the wallet first, and shows the
code, the address and the link only after a click. The service remembers this, not the page, so it also holds in a page
opened anew, and it looks once more before it tells a waiting page. A payment replaced by the same payment with a higher fee is not one that disappeared.

**Nothing old asks for money.** An invoice can be paid or expire while the page hears nothing: the tab was hidden, the
connection was lost, the device slept. When the last answer is more than 45 seconds old, by the device's clock or the
browser's own, the page hides the code, the address, the link and the copy buttons until a fresh answer has come. It
asks at once when the tab is shown again, and gives up on a request that has had no answer for 40 seconds.

**Without its node, the service asks nobody for money.** The wallet sees payments through `latarisd`, and knows only
what the node knows. When its last sync failed, when the last one that succeeded is longer ago than three polls
(`--poll-ms`; at least 90 seconds), or when the node itself is not at the network's tip, the API answers
503 `unavailable` instead of a state, and a link to a new order gets a page that says to try again later: no invoice is
made. An open page then hides the code, the address and the time left at once, and says neither that it waits for the
payment nor that the request has expired, since the customer may have paid. An invoice with nothing left to pay stays on
screen as it was. All of it goes on by itself after the next sync that succeeds: a payment made in the meantime is found
in its block and counts by that block's time.

**A node that is catching up** counts as no node. Before each sync the service asks it (`getblockchaininfo`,
`gethealth`) and takes it to be at the network's tip when `initialblockdownload` is false, `blocks` is at most two below
`headers`, on main the newest block is at most 30 minutes old, and it has at least one outbound or manual peer that
finished its handshake: a node that was just restarted may be behind by a few blocks and not know it until a peer tells
it. Peers that connected to it do not count, since whoever connects chooses them. For a node that is meant to have no
peer of its own, on a network of one or where only others connect to it, start `ltr-walletd` with
`--node-without-peers`; regtest does not need it. So `latarisd` and `ltr-walletd` can be started together after a
restart of the computer, also by a container file that starts the wallet as soon as the node answers: the service takes
orders by itself once the node has caught up. Until then its log says for each refused link which of these conditions
failed, with the node's `blocks` and `headers` and the age of its newest block, or that it has no peer, or why it could
not be asked; `getwalletinfo` shows `at_network_tip`. When main itself has had no new block for more than 30 minutes,
orders wait for the next one. A clock of the service's computer that is more than 30 minutes fast looks the same, so the
log then also says to check the clock. On the test network and on regtest, where blocks can be hours apart, the age of
the newest block does not count; but a node there that starts with a newest block more than a day old, or with none, is
still in its initial download, and the listener waits for the next block.

**After "Paid."** the page asks once a minute for one more hour (and at once when the tab is shown again), so a
reorganisation of the chain that takes the payment back shows without a reload. After that hour it asks no more: "Paid."
then says what was true when the page last asked, and opening the link again shows the state now.

## The page and its API

| Route | Answer |
|---|---|
| `GET /pay?…` | a signed link: 303 to `/i/<token>`, or a plain page saying why not |
| `GET /i/<token>` | the page (`no-store`) |
| `GET /api/invoice/<token>` | the invoice, as JSON (`no-store`) |
| `GET /api/invoice/<token>?wait=<version>` | the same, held until its `version` differs from the one given, at most 25 s |
| `GET /<file>` | the page's other files |

Anything else is 404, and any method but `GET` and `HEAD` is 405 (`HEAD` answers as `GET` would, without
the body; a `HEAD` of a link opens it as a `GET` does). A request with a body is refused (413) and a request
whose `Host` is not the public URL's host or a loopback name is refused (421); both, and every 404 and 405,
come with the headers below. The token is 64 random hex characters (from the operating system's random
source, never derived from the reference). The invoice answer:

| Field | Meaning |
|---|---|
| `state` | `waiting` (nothing paid yet), `mempool` (a payment is seen and not all of it is in a block), `confirming` (paid in blocks, fewer confirmations than `confirmations_needed`), `confirmed`, `underpaid` (every payment in a block, less than the amount), `overpaid` (more than the amount, in blocks), `expired` (nothing paid before `expires`) |
| `status`, `late` | the invoice's own status and late flag, as `getinvoice` gives them ([WALLET.md, "Payment requests"](WALLET.md)) |
| `amount`, `amount_units` | the amount asked for, as LTR with 8 decimals and as units |
| `received`, `received_units`, `unconfirmed_units` | what has arrived, and the part not in a block yet |
| `dropped` | `true` when a payment to this invoice was seen and is gone (neither in a block nor in the mempool, nor replaced by one that pays the same address) and what has arrived is less than the amount |
| `address`, `uri` | the address and its `lataris:` payment link |
| `created`, `expires`, `now` | Unix seconds; `now` is the service's clock, for the countdown |
| `confirmations`, `confirmations_needed` | the confirmations of the payments that make up the amount, and the confirmation meter's "everyday" step (10 on main, 20 on the test network, 1 on regtest unless `--regtest-confirmations` says otherwise) that `confirmed` waits for |
| `reference`, `text` | the shop's reference and the link's text |
| `shop_name`, `return_url` | from the options, or `null` |
| `network` | `main`, `devnet` or `regtest` |
| `version` | 16 hex characters that change whenever the state, amounts or confirmations do |

Errors are `{"error": "<sentence>", "reason": "not_found" | "rate_limited" | "unavailable" | "bad_request"}`.
`unavailable` (503) means that the state is not known right now, because the wallet is not in touch with its node or the
node is behind the network: it is neither "waiting" nor "expired".
The page shows `reference`, `text` and `shop_name` as text, never as HTML.

**Following the state.** The page asks with `?wait=<version>` of the answer it shows. The listener reads
the invoice again after each sync of the wallet with the node, and at the invoice's expiry, never on a
timer of its own, and answers as soon as the version differs, or after 25 s with the same answer. At most two
such requests are held per token, and at most half of `--pay-max-connections` in all; past that, a request
with `?wait=` is answered at once, as without it, and the page waits 10 s before it asks again.

**Headers.** Every answer carries:

- `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`
  (with `--pay-frame-ancestor`, that origin in place of `'none'`): no inline script or style, nothing from
  another site;
- `X-Frame-Options: DENY` (left out when `--pay-frame-ancestor` names an origin), `X-Content-Type-Options:
  nosniff`, `Referrer-Policy: no-referrer` (the page's address holds its token; the link back to the shop
  sends no referrer), `Cross-Origin-Opener-Policy` and `Cross-Origin-Resource-Policy: same-origin`, and a
  `Permissions-Policy` that turns off the camera, microphone, location and payment handlers;
- `Cache-Control: no-store`, except the page's script, style and image files.

**The page's files** are compiled into `ltr-walletd` by `bins/ltr-walletd/build.rs` from `apps/pay-page/dist`,
which is not kept in the repository. Build the page first, then the service:

```sh
pnpm install --frozen-lockfile && pnpm -r --filter "@ltr/pay-page..." --if-present run build
cargo build --release --locked -p ltr-walletd
```

An `ltr-walletd` built without the page works as a wallet service, but refuses to start with `--pay-bind` and names
the first of these commands: there is no second, simpler page. Every release (`scripts/release.sh`, the server image,
the macOS packages) builds the page first and sets `LTR_PAY_PAGE=required`, with which the Rust build fails when the
page is missing, and so do the scripts that compare two builds (`scripts/repro.sh`, `scripts/repro_containers.sh`). The
scripts then look for the page's files in the finished program (`release_pay_page_check` in `scripts/release-env.sh`).
The Rust tests can use the listener's API without the page through a variable that only debug builds know; `/i/<token>`
then answers 503 and shows no payment.

The build embeds at most 256 files and 16 MiB (8 MiB a file), leaves out hidden files and
symbolic links, and writes the files sorted by path with no absolute path or time, so the binary stays
reproducible. The page is served at `/i/<token>`, so it refers to its files by absolute paths
(`/assets/…`); files under `assets/` are cached for a year and should carry a content hash in their name;
`index.html` is served only at `/i/<token>`.

## Limits

| Limit | Value |
|---|---|
| open invoices made through the listener (unpaid, pending, or underpaid with time left) | `--pay-max-open`, 50: a new reference is refused (503) at the limit |
| new invoices per minute | `--pay-invoices-per-minute`, 10 (429 past it) |
| new invoices while the wallet is not in touch with its node, or the node is behind the network | none (503) |
| connections | `--pay-max-connections`, 64; a connection closes after 60 s without a byte from the client and 10 minutes after it opened |
| request size | `--pay-max-request-bytes`, 4,096 bytes of path and query (414); no body (413) |
| requests per client | 120 a minute (an IPv6 client counted by its /64) |
| requests per invoice token | 30 a minute, counted for tokens that exist only |
| long-polls held | 2 per token, half of `--pay-max-connections` in all |
| records | 100,000 references |

## If the server is lost

Every order that is opened uses an address, and most unpaid ones expire: the limit of open invoices does not bound how
many unpaid addresses follow one another. A wallet restored from its words looks through 100 unpaid addresses in a row by
itself (WALLET.md, "The address window"), so after more than that, a payment to a later address is **not found by a plain
restore**, although nothing is lost: the words hold every address.

The service says when that point is reached. It logs once, and `getwalletinfo` shows from then on, `restore_gap`: the
window a restore needs (a full hundred, at most 5,000, `null` while a plain restore finds everything). Note the number
with the words, off the server; it can grow. Orders go on as before. It follows the order in which orders are paid, as a
restore reads the chain from its start: it falls again when one of the earlier of those orders is paid, not when the last
one is.

- **A wallet with its keys** (made from words): restore it from the words, start the service, wait until
  `getwalletinfo` shows `restore_scanning: false`, then run
  ```sh
  ltr-wallet-cli rescan --gap 200        # the number noted; without one: --gap 5000, the most there is
  ```
- **More than 5,000 in a row** is further than a rescan looks. The service then logs that too, once: note
  `next_index.receive` from `getwalletinfo` with the words, and again from time to time. It is the number of addresses
  handed out. After a restore, rescan with `--gap 5000`, and again as long as that finds more: every payment found moves
  the window on. For the rest, export as many keys as the number noted from the restored wallet
  (`export-watch --count <number>`; above about 8,000 in parts, as below) and make a watch-only wallet from them: it
  looks at every one, and the wallet with the words signs for what it finds (WALLET.md, "Offline signing").
- **A watch-only wallet** looks at every key it was given, however many are unpaid. Make it again from the same
  `export-watch` bundles, or from a new one with at least as many keys as the shop had used (`next_index.receive` in
  `getwalletinfo`): `ltr-wallet-cli --walletdir ~/shop-keys export-watch --count 2000`. Above about 8,000 addresses a
  bundle is larger than the 64 MiB that the API takes at once: export the keys in parts
  (`export-watch --start 0 --count 8000`, then `--start 8000 --count 8000`, and so on), make the wallet from the first
  part, add each of the others with `ltr-wallet-cli call importwatchkeys - < part2.json`, and then run
  `ltr-wallet-cli rescan`, so that the blocks already read are searched for the added keys too. The words and the wallet
  behind it are on the other machine; if that wallet is itself restored from its words, the rescan above applies to it.

**Orders that were open.** The words and the exported keys hold every address, but not which orders the lost server gave
them to. A wallet made again from them knows none of those orders, and gives an address that was never paid to a new one: a
late payment for an old order would then pay the new one. So keep the two apart:

1. **New orders on new keys.** Make a new wallet (new words) on the machine that keeps the words, export its keys, and set up
   the new server with them ("Setting it up"). The new server makes a new `pay.key`: give it to the shop's server. The
   links signed with the old key stop working, so nobody is asked to pay an order again that was paid on the lost server.
2. **Old orders on the old keys.** Make a second watch-only wallet from the old bundle, in a wallet directory of its own and
   **without** `--pay-bind`: it shows what still arrives for the old orders. Match such a payment to its order by its
   address, which every webhook event of the order named, or ask the customer for the transaction.
3. **Orders without a payment.** Send the customer a new link with a new reference (`1042-2`), and say that a payment on its
   way counts and need not be made twice.

**A copy of the wallet directory** holds the orders and their addresses as of the time it was made (WALLET.md, "Files").
One made after the service was stopped for good is complete: start it on the new server and go on, and never start both. An
**older** copy lacks every order opened since. Use it as the second wallet of step 2, where it shows the orders it knows,
and take new orders on new keys all the same.

## What an attacker can do

**Without the pay key** (anyone on the internet):

- cannot make the wallet create an invoice: a link without a valid signature makes nothing, and the
  signature covers the amount, the reference, the expiry and the text;
- cannot read any invoice without its page token (256 random bits), nor anything else of the wallet;
- can send requests up to the limits above, which bound the service's work; a flood beyond them is for the
  reverse proxy or the network to stop. The per-client count keeps 10,000 clients at most: a flood from more
  addresses than that in a minute (many IPv6 networks) holds back new clients until the minute ends.

**With a valid link** (a customer, or anyone the link reaches):

- can open it any number of times: it always shows the one invoice of its reference, and cannot be replayed
  into more invoices or changed to another amount;
- sees that invoice's amount, address, state and the shop's reference and text, nothing more;
- cannot use it after its expiry.

**Through the shop's own checkout** (a competitor, or anyone who can start orders): every order the shop
signs a link for, and that is opened, holds one of the `--pay-max-open` places until it is paid or expires,
and the expiry may be up to 30 days away. Someone who starts many orders can fill those places, and new
customers are then refused (503) until invoices expire. Give links a short expiry (an hour or less), make a
link only when the customer is about to pay, and limit orders per customer in the shop itself.

**With the pay key** (the shop's server taken over, or the key copied): can make invoices for any reference,
up to the limits, and read them. The key moves no coin and reveals no other invoice; with a watch-only wallet
behind the listener, a take-over of the wallet service cannot spend either. Replace a leaked key: stop the
service, delete `pay.key`, start it, and give the shop's server the new key (links signed with the old key
stop working).

The service logs neither the pay key nor page tokens. See also THREAT_MODEL.md, "Local services and the
browser".

## A donation button without a server

A donation needs no invoice and no listener: a `lataris:` link to an address of yours, with a label and no
amount, lets each giver choose how much.

1. Take an address for donations and label it, so gifts are easy to find in the history:
   ```sh
   ltr-wallet-cli call getnewaddress '{"label": "Donations"}'
   ```
2. Write the link: `lataris:<address>?label=Donations%20to%20Corner%20Caf%C3%A9`. `ltr-wallet-cli parse-uri
   '<link>'` checks it.
3. Put it on a page as a link, and as a QR code for phones:
   ```html
   <a href="lataris:ltr1…?label=Donations%20to%20Corner%20Caf%C3%A9">Donate in LTR</a>
   <img src="donate.png" width="200" height="200" alt="QR code of the Lataris donation link">
   ```
   ```sh
   qrencode -s 8 -o donate.png 'lataris:ltr1…?label=Donations%20to%20Corner%20Caf%C3%A9'
   ```
   Any QR code generator that runs on your own computer will do; the web wallet's Receive page also shows the
   QR code of a link with a label and no amount.

Everyone can see what an address published this way has received, and every gift to it is linked to the
others on the chain. Show the address in full next to the button, so a giver can compare it with what their
wallet shows.

## Tests

- `bins/ltr-walletd/src/pay/link.rs`: the known answers shared with the SDK, each field changed after
  signing, the signature compared through the constant-time check, expiry, amount and length limits,
  malformed links.
- `bins/ltr-walletd/src/pay.rs` and `pay/store.rs`: options, the public URL and `Host` with and without
  the scheme's own port, the refusals that a customer may meet (a link with other details, an expired one, one that comes
  when no payment can be taken or past a limit) in the customer's language, the key file (made once, mode 0600, kept apart
  from the webhook secret), the rate limiters, client addresses behind a local or trusted proxy, the records
  across a restart; on a listener of its own: methods, bodies (`Content-Length`, chunked, both, two lengths),
  HTTP/1.0 without `Host`, another `Host`, absolute-form targets, percent-encoded and dot-segment paths,
  double slashes, oversized and too many headers, two requests in one, `HEAD`, each with the listener's
  headers and nothing made; unknown tokens not counted per token; the long-poll caps; one invoice for a
  reference opened by many at once and the rate held under racing; no state and no new invoice while the last sync
  failed, none has ended yet, the last one is three polls old, or the node is behind the network; a stop between a
  record and its invoice; a record whose invoice has another address shown to nobody; an invoice
  made by hand never taken for the listener's own; a reference signed again after its record is gone.
- `bins/ltr-walletd/src/node.rs`: when a node counts as at the network's tip, on each network, and that an answer which
  leaves something out does not.
- `bins/ltr-walletd/tests/pay.rs`: a build without the page refuses `--pay-bind`, before it makes the pay key, and
  names the command that builds the page; one without a webhook warns; a service whose node is still in its initial
  download takes orders by itself after the node's first new block; a watch-only service with the listener on regtest: a
  signed link makes one invoice however often it is opened; another amount, a forged, tampered, expired or malformed link
  makes nothing; the rate and open-invoice caps hold (across a restart); the page and API with their
  headers; a payment followed from waiting to the mempool (a waiting request answers on the change) to
  confirmed; a payment whose fee is raised, then taken back, then made again; the webhook; an order opened from a link of `ltr-wallet-cli`, paid, confirmed and in the webhook; every wallet API path, the browser routes and the cookie refused on the
  listener, and the pay routes absent from the main listener; the links `ltr-wallet-cli invoice pay-link` refuses.
- `apps/pay-page`: unit tests (reading the API's answers, following an invoice, the countdown, each state in each
  language, the link for a missing part, what an open page shows while the service cannot see payments); in a browser against a stand-in for the listener with the same headers, every
  state on a phone and a computer, light and dark, in English and Arabic, with automatic accessibility checks and no
  request to another host (`e2e/pay.spec.ts`); and on regtest with the real services, a link signed by the SDK and one
  made by `ltr-wallet-cli`, each opened, paid, followed to "Paid." and told to the shop by the webhook
  (`e2e/real.spec.ts`); then an invoice paid in two parts, one paid too much, one that expires and is paid late, a payment
  with its fee raised and then taken back, and a reorganisation after "Paid.", each with what the webhook says.
- `bins/ltr-walletd/tests/shop.rs`: the example under "When to ship", run with Python on the events that the service
  sends: an order paid in time and in full is shipped once, also by its second reference; one paid through an older link
  for less, or after the time to pay, is held; on a test network nothing is shipped. A further payment for a shipped
  order, through its other link or to the same address, is told once; an order paid in part through one link and in full
  through the other is held. A service started on an older copy
  of its wallet directory never gives an event an id that was used before. A reorganisation that puts the payment in a
  newer block, together with one more payment, is told as `undone`, and the example then holds the order. With the node
  away, an order that was paid and one whose time ran out are neither asked for nor called expired, and no order is opened;
  both go on when the node is back. The same holds with a node that answers but is catching up with the network; the
  webhook then calls no order expired either, tells what the node does show, and reports an order that nobody paid as
  `expired` once the node has caught up. A request paid in part keeps its place among the open ones until the rest is
  paid.
- `bins/ltr-walletd/tests/walletd.rs`: the webhook's `confirmed` at one and at three confirmations, and
  `--regtest-confirmations` refused on main and the test network; `restore_gap` and its one log line. Neither names a
  window wider than `rescan` takes (`crates/ltr-wallet/src/wallet/shop.rs`, `bins/ltr-walletd/src/service.rs`).
  `crates/ltr-wallet/tests/address_window.rs`: a restore with one address less than that window misses the payment, and
  with the window finds it, also when a late order was paid before earlier ones, and when one transaction paid two
  orders.
- `packages/sdk/src/paylink.test.ts`: `signPayLink` against the same known answers, every field changing
  the signature, the refusals, and no signing in a browser.
