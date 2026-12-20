=== Lataris Pay for WooCommerce ===
Contributors: lataris
Tags: woocommerce, payments, lataris, ltr, cryptocurrency
Requires at least: 6.7
Requires PHP: 8.1
Stable tag: 0.1.0
License: GPLv2 or later
License URI: https://www.gnu.org/licenses/gpl-2.0.html

Accept LTR in WooCommerce through your own Lataris wallet service. Orders count as paid only once the payment is confirmed in blocks.

== Description ==

Lataris Pay adds "LTR (Lataris)" as a payment method. It works with your own `ltr-walletd`, the Lataris wallet service, running on your server or your network.

* Each order gets one payment request from your wallet service, for the exact amount, on an address used for that order alone.
* The customer sees the address, the amount, a QR code of the payment link, the time left to pay and the state of the payment, which updates by itself.
* The order counts as paid only when the payment is in a block with enough confirmations and enough of the network's work on top, at the level you choose. A payment that is not yet in a block never counts.
* Each case gets a note. An underpaid order waits on hold until the rest arrives in time; an overpaid order is paid, with a note of the difference to refund by hand. Money that completes the amount after the time to pay, an order edited after its payment request, and a payment that leaves the chain after the order was paid are held for you and never marked paid on their own; an order held after a reorganisation returns to its paid status once the same payment is back in a block with enough work. More money sent to a paid order's address later only adds a note.
* The shop currency can be LTR, or one other currency with a fixed rate you set, stated in that currency. Orders in any other currency (a currency switcher, an order made in another currency) cannot be paid in LTR: the method is not offered for them. The plugin never fetches a price from anywhere.
* Works with the classic checkout and the block checkout, and with WooCommerce's order tables (HPOS).
* Comes in English, Arabic, German, Spanish, French, Italian, Japanese, Korean, Brazilian Portuguese, Russian, Albanian, Turkish and Simplified Chinese.

= What this plugin never does =

* It never connects to any service except the wallet service at the URL you set. No price feeds, no QR code services, no tracking.
* It never holds keys or recovery words and never sends coins. Refunds are made by hand from your wallet.
* It never prints, logs or sends to a browser the wallet service credential or the webhook secret.

= Use a watch-only wallet =

The wallet service has a single credential, and that credential has every right, spending included, while the wallet is unlocked. There is no credential limited to payment requests. Connect the shop to a **watch-only wallet**: it makes payment requests and sees payments, but holds no keys and cannot spend. "Check the connection" on the connection page says which kind of wallet is connected.

== Installation ==

1. Run `ltr-walletd` with a watch-only wallet for the shop, on the same network you will choose here, and with webhooks on: `--webhook-url https://your-shop.example/wp-json/lataris-pay/v1/webhook` (add `--webhook-allow-private` when the shop is on the same computer or network).
2. Install and activate the plugin (WooCommerce must be active).
3. Open WooCommerce > Lataris connection. Enter the wallet service URL (normally `http://127.0.0.1:47334/` on the main network), the network, and the credential: either the path of the wallet folder's `.cookie` file, read each time, or a stored credential.
4. Click "Check the connection", then "Fetch the webhook secret from the wallet service".
5. Open WooCommerce > Settings > Payments > LTR (Lataris), enable it, and set the level and the time to pay. If the shop currency is not LTR, set the fixed rate.

The full guide is docs/WOOCOMMERCE.md in the Lataris repository.

== Frequently Asked Questions ==

= When does an order count as paid? =

When payments in blocks that the wallet first saw before the time to pay ran out make up at least the amount, and the ones that make it up have the confirmations and the network work your level asks for. Money that completes the amount after the time to pay is never counted on its own. The plugin reads all of this from the wallet service each time; a webhook only tells it when to look.

= What if a webhook is lost? =

Every open order is also checked once a minute by WooCommerce's scheduled actions, so a lost webhook only delays an order.

= What happens with too little, too much, or a late payment? =

Too little: the order stays on hold and the customer is asked for the rest; it is paid if the rest arrives before the time to pay ends. Too much: the order is paid and a note tells you the difference, to refund by hand if needed. Late (any money that completes the amount after the time to pay): the order is held for you to review, never marked paid automatically.

= How do refunds work? =

By hand. Send the coins from your wallet, then record the refund in WooCommerce. The plugin never sends coins.

= Can the wallet service be on another server? =

Yes, at a private network address, or behind HTTPS for any other address. Plain http:// is accepted only for the same computer or a private address; on a private network, plain http:// carries the credential in clear across that network, so use it only on a network you trust. The cookie file can be read only when the wallet service is on the same computer; for another server, store the credential, which is then kept in clear in the WordPress database (and in its backups). The wallet service must also accept the host name you use (`--allow-host`). The plugin's requests to it never go through a proxy set in wp-config.php (`WP_PROXY_HOST`).

= What about stock? =

WooCommerce reduces stock when the order goes on hold at checkout, so an unpaid order keeps its items reserved until the time to pay ends and the order is cancelled. For scarce items, set a short time to pay.

= Multisite? =

On a multisite network, only network administrators can set the wallet connection.

== External services ==

This plugin connects to one service only: the Lataris wallet service (`ltr-walletd`) at the URL the administrator sets. That service is run by the shop itself. The plugin sends it requests to make payment requests (the amount, a label naming the order and shop, and the time to pay) and to read their state, authenticated with the credential the administrator sets. Nothing is sent anywhere else.

== Changelog ==

= 0.1.0 =
* First release.
