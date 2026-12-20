#!/usr/bin/env bash
# End-to-end test of the WooCommerce plugin on a local test network (regtest), for the CI workflow
# .github/workflows/woocommerce.yml. It starts latarisd and three ltr-walletd services built from
# this repository (a key wallet that only exports watch keys, the shop's watch-only wallet with
# webhooks on, and a customer wallet), WordPress, WooCommerce and WP-CLI from their official
# images, installs the plugin from the zip build.sh made, and checks, through the Store API (the
# block checkout's path), the webhook route and WP-CLI:
#
#   WooCommerce's order storage as asked (HPOS=yes: the order tables; HPOS=no: the posts table);
#   checkout with the wallet service unreachable; exact payment (not paid in the mempool, paid in a
#   block); the emails (only the on-hold email carries the payment details, the paid order's email
#   does not); a forged, a stale and a replayed webhook; underpayment then top-up; overpayment;
#   expiry then a late payment; a payment removed by a reorganisation and mined again; a lost webhook
#   recovered by the scheduled check; the customer's order page (the payment box with its address and
#   QR code) fetched with the order key; the connection page and the order's edit page fetched as the
#   administrator; nothing secret in any of those pages or in the logs.
#
#   All of it runs with a proxy set in wp-config.php (WP_PROXY_HOST, to a port where nothing listens)
#   and the shop's wallet service on 127.0.0.2, an address WordPress itself would send through the
#   proxy: every payment working shows that the plugin's requests go direct.
#
# Needs docker, curl, jq, php and target/debug/{latarisd,ltr-walletd}. Uses ports 80, 3306, 47535-47536
# and 48444-48445 on 127.0.0.1 and 47534 on 127.0.0.2. Leaves its files in $E2E_DIR (default:
# $RUNNER_TEMP/ltrpay-e2e). HPOS (yes or no, default yes) picks WooCommerce's order storage.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
E2E_DIR="${E2E_DIR:-${RUNNER_TEMP:-/tmp}/ltrpay-e2e}"
WP_IMAGE="${WP_IMAGE:?set WP_IMAGE}"
CLI_IMAGE="${CLI_IMAGE:?set CLI_IMAGE}"
DB_IMAGE="${DB_IMAGE:?set DB_IMAGE}"
WC_VERSION="${WC_VERSION:?set WC_VERSION}"
HPOS="${HPOS:-yes}"
case "$HPOS" in yes|no) ;; *) echo "HPOS must be yes or no" >&2; exit 1 ;; esac
SITE="http://127.0.0.1"
NODE_RPC=48444
SHOP=47534
SHOP_HOST=127.0.0.2
CUSTOMER=47535
KEYS=47536
PASSWORD="customer wallet password"
mkdir -p "$E2E_DIR"
: > "$E2E_DIR/pids"
# The programs this script started stop with it (by their own process ids).
trap 'while read -r p; do kill "$p" 2>/dev/null || true; done < "$E2E_DIR/pids"' EXIT

say() { printf '\n== %s\n' "$*"; }
# fail <why>: once the shop is up, also says what the orders, the webhook route and the wallet service show.
fail() {
  printf 'FAIL: %s\n' "$*" >&2
  if [ -n "${SHOP_UP:-}" ] && [ -z "${IN_FAIL:-}" ]; then IN_FAIL=1; diagnose >&2 || true; fi
  exit 1
}
diagnose() {
  echo "-- orders: id, status, the plugin's state, watched, payment request; then their notes"
  wp eval 'foreach ( wc_get_orders( array( "limit" => 30, "orderby" => "id", "order" => "ASC", "status" => array_keys( wc_get_order_statuses() ) ) ) as $o ) { echo $o->get_id(), " ", $o->get_status(), " state=", $o->get_meta( "_ltrpay_state" ), " open=", $o->get_meta( "_ltrpay_open" ), " request=", $o->get_meta( "_ltrpay_invoice_id" ), "\n"; foreach ( wc_get_order_notes( array( "order_id" => $o->get_id() ) ) as $n ) { echo "    note: ", wp_strip_all_tags( $n->content ), "\n"; } }' || true
  echo "-- the webhook route's last requests"
  docker logs ltrpay-wp 2>&1 | grep -F 'lataris-pay/v1/' | tail -8 || true
  echo "-- the shop wallet's last lines"
  tail -6 "$E2E_DIR/shop.log" || true
}

# JSON-RPC to the node or a wallet service: rpc <port> <cookie file> <method> [params JSON]
rpc() {
  local port="$1" cookie="$2" method="$3" params="${4:-[]}" out host=127.0.0.1
  [ "$port" = "$SHOP" ] && host="$SHOP_HOST"
  # The body goes in on standard input: a bundle of watch keys is far longer than a command line may be.
  out="$(printf '{"jsonrpc":"2.0","id":1,"method":"%s","params":%s}' "$method" "$params" \
    | curl -sS --fail-with-body -u "$(cat "$cookie")" -H 'Content-Type: application/json' \
      --data-binary @- "http://$host:$port/")" \
    || fail "$method: $out"
  if [ "$(jq -r 'has("error") and .error != null' <<<"$out")" = "true" ]; then fail "$method: $out"; fi
  jq -c '.result' <<<"$out"
}
node() { rpc "$NODE_RPC" "$E2E_DIR/node/regtest/.cookie" "$@"; }
shop() { rpc "$SHOP" "$E2E_DIR/shop/.cookie" "$@"; }
customer() { rpc "$CUSTOMER" "$E2E_DIR/customer/.cookie" "$@"; }

WP_ENV=(-e WORDPRESS_DB_HOST=127.0.0.1:3306 -e WORDPRESS_DB_USER=wp -e WORDPRESS_DB_PASSWORD=wp -e WORDPRESS_DB_NAME=wp)
wp() {
  docker run --rm --network host --user 33:33 "${WP_ENV[@]}" -v ltrpay-wp:/var/www/html \
    -v "$ROOT/plugins/woocommerce/dist:/dist:ro" "$CLI_IMAGE" \
    php -d memory_limit=512M /usr/local/bin/wp --path=/var/www/html "$@"
}
weval() { wp eval "$1"; }

# wait_for <what> <seconds> <command…>: until the command (run in a subshell, so a failure inside it
# does not end the script) succeeds.
wait_for() {
  local what="$1" secs="$2"; shift 2
  local end=$((SECONDS + secs))
  until ( "$@" ) >/dev/null 2>&1; do
    [ "$SECONDS" -lt "$end" ] || fail "timed out waiting for $what"
    sleep 1
  done
}

status_of() { weval "echo wc_get_order($1)->get_status();"; }
meta_of() { weval "echo wc_get_order($1)->get_meta('$2');"; }
is_status() { [ "$(status_of "$1")" = "$2" ]; }
is_state() { [ "$(meta_of "$1" _ltrpay_state)" = "$2" ]; }
has_coins() { [ -n "$(customer getbalances | jq -r '.confirmed | tostring | gsub("[.0]"; "")')" ]; }
expect_status() { local got; got="$(status_of "$1")"; [ "$got" = "$2" ] || fail "order $1: expected $2, got $got ($3)"; echo "ok   order $1 is $2: $3"; }
expect_meta() { local got; got="$(meta_of "$1" "$2")"; [ "$got" = "$3" ] || fail "order $1: $2 expected $3, got $got"; echo "ok   order $1 $2 = $3"; }

mine() { node generatetoaddress "[$1, \"$CUST_ADDR\"]" >/dev/null; }
pay() {
  customer unlock "{\"password\":\"$PASSWORD\",\"timeout\":60}" >/dev/null
  customer send "{\"address\":\"$1\",\"amount\":\"$2\"}" | jq -r '.txid'
}

# ---------------------------------------------------------------------------------------------------
say "regtest node and wallet services"
BIN="$ROOT/target/debug"
mkdir -p "$E2E_DIR/node"
"$BIN/latarisd" --network regtest --datadir "$E2E_DIR/node" --rpcport "$NODE_RPC" --p2pport 48445 --nolisten \
  >"$E2E_DIR/node.log" 2>&1 & echo $! >>"$E2E_DIR/pids"
wait_for "latarisd" 60 node getblockcount
NODE_URL="http://127.0.0.1:$NODE_RPC/"
start_wallet() {
  local name="$1" port="$2"; shift 2
  "$BIN/ltr-walletd" --network regtest --datadir "$E2E_DIR/node" --walletdir "$E2E_DIR/$name" --rpcport "$port" \
    --node-url "$NODE_URL" --poll-ms 200 "$@" >"$E2E_DIR/$name.log" 2>&1 &
  echo $! >"$E2E_DIR/$name.pid"; cat "$E2E_DIR/$name.pid" >>"$E2E_DIR/pids"
  wait_for "ltr-walletd $name" 60 test -s "$E2E_DIR/$name/.cookie"
  wait_for "ltr-walletd $name answering" 60 rpc "$port" "$E2E_DIR/$name/.cookie" getwalletinfo
}
start_wallet keys "$KEYS"
start_wallet customer "$CUSTOMER"
start_wallet shop "$SHOP" --rpcbind "$SHOP_HOST" --allow-host "$SHOP_HOST" --webhook-url "$SITE/?rest_route=/lataris-pay/v1/webhook" --webhook-allow-private --webhook-retry-ms 1000

# The shop's wallet is watch-only: its keys come from a wallet that then stops.
rpc "$KEYS" "$E2E_DIR/keys/.cookie" createwallet '{"password":"key wallet password"}' >/dev/null
rpc "$KEYS" "$E2E_DIR/keys/.cookie" unlock '{"password":"key wallet password","timeout":60}' >/dev/null
BUNDLE="$(rpc "$KEYS" "$E2E_DIR/keys/.cookie" exportwatchkeys '{"count":200}')"
kill "$(cat "$E2E_DIR/keys.pid")"
shop createwatchonly "{\"keys\":$BUNDLE}" >/dev/null
[ "$(shop getwalletinfo | jq -r '.kind')" = "watchonly" ] || fail "the shop wallet is not watch-only"

customer createwallet "{\"password\":\"$PASSWORD\"}" >/dev/null
CUST_ADDR="$(customer getnewaddress | jq -r '.')"
mine 101
wait_for "the customer's coins" 60 has_coins

# ---------------------------------------------------------------------------------------------------
say "WordPress $WP_IMAGE, WooCommerce $WC_VERSION, WP-CLI $CLI_IMAGE"
docker volume create ltrpay-wp >/dev/null
docker run -d --name ltrpay-db --network host -e MARIADB_DATABASE=wp -e MARIADB_USER=wp -e MARIADB_PASSWORD=wp \
  -e MARIADB_RANDOM_ROOT_PASSWORD=1 "$DB_IMAGE" >/dev/null
docker run -d --name ltrpay-wp --network host "${WP_ENV[@]}" -v ltrpay-wp:/var/www/html "$WP_IMAGE" >/dev/null
wait_for "WordPress files" 120 docker exec ltrpay-wp test -f /var/www/html/wp-config.php
wait_for "the database" 120 wp db check
# WooCommerce's setup needs more than PHP's 128 MB: WP-CLI runs with 512 MB (above), the site's pages with the same.
wp config set WP_MEMORY_LIMIT 512M >/dev/null
wp config set WP_MAX_MEMORY_LIMIT 512M >/dev/null
wp core install --url="$SITE" --title="Test Shop" --admin_user=admin --admin_password=admin --admin_email=admin@example.invalid --skip-email
wp plugin install woocommerce --version="$WC_VERSION" --activate
ZIP="$(ls "$ROOT"/plugins/woocommerce/dist/lataris-pay-*.zip)"
# WooCommerce, once activated, sends the next admin request to its setup wizard; under WP-CLI that redirect
# ends the next plugin command at once, with no message and exit 0. The wizard's flag is cleared first.
wp transient delete _wc_activation_redirect || true
# A new WooCommerce shop shows visitors a "coming soon" page in place of its own pages: this one is open.
wp option update woocommerce_coming_soon no
wp plugin install "/dist/$(basename "$ZIP")" --activate
# The plugin's folder name comes from the zip: say what is there if it is not the one expected.
wp plugin is-active lataris-pay || {
  wp plugin list || true
  docker run --rm --user 33:33 -v "$ROOT/plugins/woocommerce/dist:/dist:ro" --entrypoint ls "$CLI_IMAGE" -la /dist || true
  fail "the plugin is not active after its install"
}
# WooCommerce's order storage: the order tables (HPOS, a fresh install's default) or the posts table.
if [ "$HPOS" = no ]; then
  wp wc hpos disable >/dev/null 2>&1 || wp option update woocommerce_custom_orders_table_enabled no
else
  wp wc hpos enable >/dev/null 2>&1 || wp option update woocommerce_custom_orders_table_enabled yes
fi
[ "$(weval 'echo Automattic\WooCommerce\Utilities\OrderUtil::custom_orders_table_usage_is_enabled() ? "yes" : "no";')" = "$HPOS" ] \
  || fail "WooCommerce's order tables are not set to HPOS=$HPOS"
echo "ok   order storage: HPOS=$HPOS"
wp option update woocommerce_currency LTR
wp option update woocommerce_default_country US:CA
PRODUCT="$(wp wc product create --name='Test item' --regular_price=1.50 --virtual=true --user=admin --porcelain)"
DEAR="$(wp wc product create --name='Large item' --regular_price=3.00 --virtual=true --user=admin --porcelain)"
# Test-only helpers: a short time to pay for the expiry case (an option this test sets and clears);
# a guest's order page shown with its key alone (WooCommerce otherwise asks for the order's email
# address first); every email written to a file, named after the WooCommerce email it is, instead of
# being sent.
docker exec -i ltrpay-wp sh -c 'mkdir -p /var/www/html/wp-content/mu-plugins && cat > /var/www/html/wp-content/mu-plugins/ltrpay-ci.php' <<'PHP'
<?php
add_filter( 'lataris_pay_invoice_expiry', static function ( $s ) { return (int) get_option( 'ltrpay_ci_expiry', $s ); } );
add_filter( 'woocommerce_order_email_verification_required', '__return_false' );
add_action( 'woocommerce_email_header', static function ( $heading, $email = null ) { $GLOBALS['ltrpay_ci_email'] = is_object( $email ) && isset( $email->id ) ? $email->id : 'other'; }, 1, 2 );
add_filter(
	'pre_wp_mail',
	static function ( $short, $atts ) {
		$dir = WP_CONTENT_DIR . '/uploads/ltrpay-mails';
		wp_mkdir_p( $dir );
		$to = is_array( $atts['to'] ) ? implode( ',', $atts['to'] ) : (string) $atts['to'];
		file_put_contents( $dir . '/' . sprintf( '%.6f', microtime( true ) ) . '-' . ( $GLOBALS['ltrpay_ci_email'] ?? 'other' ) . '.txt', "To: $to\nSubject: {$atts['subject']}\n\n{$atts['message']}" );
		$GLOBALS['ltrpay_ci_email'] = 'other';
		return true;
	},
	10,
	2
);
PHP
docker exec ltrpay-wp chown -R www-data:www-data /var/www/html/wp-content/mu-plugins
[ "$(weval 'echo has_filter( "pre_wp_mail" ) ? "yes" : "no";')" = yes ] || fail "the test helpers (wp-content/mu-plugins/ltrpay-ci.php) are not loaded"
# A proxy for WordPress's outgoing requests, set only now that the plugins are installed: nothing
# listens on port 9, so any request that goes through it fails.
wp config set WP_PROXY_HOST 127.0.0.1
wp config set WP_PROXY_PORT 9 --raw
[ "$(weval 'echo ( new WP_HTTP_Proxy() )->send_through_proxy( "http://127.0.0.2:47534/" ) ? "proxied" : "direct";')" = proxied ] \
  || fail "WordPress would not send a request to 127.0.0.2 through the proxy: the proxy check proves nothing"

connect() { # connect <wallet URL>
  weval "update_option( 'lataris_pay_connection', array( 'url' => '$1', 'network' => 'regtest', 'credential_mode' => 'value', 'credential' => trim( '$(cat "$E2E_DIR/shop/.cookie")' ), 'webhook_secret' => get_option( 'lataris_pay_connection', array() )['webhook_secret'] ?? '' ), false );"
}
connect "http://$SHOP_HOST:$SHOP/"
weval "update_option( 'woocommerce_lataris_pay_settings', array( 'enabled' => 'yes', 'title' => 'Pay with LTR', 'level' => 'everyday', 'expiry_minutes' => '60' ) );"
# The plugin's own client fetches the webhook secret and reads the wallet's kind.
weval '$c = LatarisPay\WP\Settings::connection(); $c["webhook_secret"] = LatarisPay\WP\Settings::client()->webhook_secret(); update_option( "lataris_pay_connection", $c, false );'
[ "$(weval 'echo LatarisPay\WP\Settings::client()->wallet_info()["kind"];')" = "watchonly" ] || fail "the plugin does not see a watch-only wallet"
[ "$(weval 'echo LatarisPay\WP\Settings::webhook_ready() ? "yes" : "no";')" = "yes" ] || fail "no webhook secret"
SECRET="$(shop getwebhooksecret | jq -r '.secret')"
SHOP_UP=1
[ "$(wp action-scheduler action list --hook=lataris_pay_sweep --status=pending --format=count)" -ge 1 ] || fail "the scheduled check is not scheduled"
echo "ok   connected (direct, past the proxy), watch-only, webhook secret stored, scheduled check registered"

# ---------------------------------------------------------------------------------------------------
# checkout <product id>: places an order through the Store API; prints the response.
checkout() {
  local headers token nonce
  headers="$(mktemp)"
  curl -sS -D "$headers" -o /dev/null "$SITE/?rest_route=/wc/store/v1/cart"
  token="$(awk 'tolower($1)=="cart-token:"{print $2}' "$headers" | tr -d '\r')"
  nonce="$(awk 'tolower($1)=="nonce:"{print $2}' "$headers" | tr -d '\r')"
  curl -sS -H "Cart-Token: $token" -H "Nonce: $nonce" -H 'Content-Type: application/json' \
    --data "{\"id\":$1,\"quantity\":1}" "$SITE/?rest_route=/wc/store/v1/cart/add-item" >/dev/null
  curl -sS -H "Cart-Token: $token" -H "Nonce: $nonce" -H 'Content-Type: application/json' --data '{
    "billing_address":{"first_name":"Ada","last_name":"Test","address_1":"1 Test Street","city":"Testville","state":"CA","postcode":"94000","country":"US","email":"ada@example.invalid"},
    "payment_method":"lataris_pay"}' "$SITE/?rest_route=/wc/store/v1/checkout"
}
place() { # place <product id> -> order id
  local r; r="$(checkout "$1")"
  [ "$(jq -r '.payment_result.payment_status // empty' <<<"$r")" = "success" ] || fail "checkout: $r"
  jq -r '.order_id' <<<"$r"
}

say "checkout with the wallet service unreachable"
connect "http://127.0.0.1:47599/"
R="$(checkout "$PRODUCT")"
grep -q "not available right now" <<<"$R" || fail "the customer is not told: $R"
OID="$(weval '$ids = wc_get_orders( array( "limit" => 1, "return" => "ids", "orderby" => "id", "order" => "DESC", "status" => array( "checkout-draft", "pending", "failed" ) ) ); echo $ids ? $ids[0] : "";')"
[ -n "$OID" ] || fail "the failed checkout left no order to look at"
expect_meta "$OID" _ltrpay_invoice_id ""
[ "$(shop listinvoices | jq 'if type == "array" then length else (.invoices | length) end')" = 0 ] || fail "the wallet has an invoice already"
connect "http://$SHOP_HOST:$SHOP/"
echo "ok   no payment request, the customer is told"

say "exact payment: seen in the mempool, paid in a block"
O1="$(place "$PRODUCT")"
expect_status "$O1" on-hold "waiting for payment"
expect_meta "$O1" _ltrpay_amount_units 150000000
A1="$(meta_of "$O1" _ltrpay_address)"
I1="$(meta_of "$O1" _ltrpay_invoice_id)"
[ "$(shop getinvoice "{\"id\":$I1}" | jq -r '.address')" = "$A1" ] || fail "the order's address is not the invoice's"
# The order is found by its payment request, and only it: the order of the failed checkout above is
# an LTR order too, and the two order storages take a meta query differently.
FOUND="$(weval "echo implode( ',', LatarisPay\\WP\\Orders::find_all( $I1, '$A1', 5 ) );")"
[ "$FOUND" = "$O1" ] || fail "the payment request of order $O1 is tied to: $FOUND"
[ "$(weval "echo implode( ',', LatarisPay\\WP\\Orders::open_ids( 20 ) );")" = "$O1" ] || fail "the watched orders are not just order $O1"
echo "ok   order $O1 alone is found by its payment request, and alone is watched"
TX1="$(pay "$A1" 1.5)"
wait_for "the payment seen" 30 is_state "$O1" seen
expect_status "$O1" on-hold "a payment in the mempool never counts"
mine 1
wait_for "order $O1 paid" 60 is_status "$O1" processing
expect_status "$O1" processing "paid by the webhook"
[ "$(weval "echo wc_get_order($O1)->get_transaction_id();")" = "$TX1" ] || fail "transaction id not recorded"

say "the emails: only the on-hold email carries the payment details"
mails_with() { docker exec ltrpay-wp sh -c "grep -l -F -- '$1' /var/www/html/wp-content/uploads/ltrpay-mails/*.txt 2>/dev/null" || true; }
WITH_A1="$(mails_with "$A1")"
[ -n "$WITH_A1" ] || fail "no email carries order $O1's address (were emails captured? $(docker exec ltrpay-wp ls /var/www/html/wp-content/uploads/ltrpay-mails 2>&1))"
OTHERS="$(grep -v -e '-customer_on_hold_order\.txt$' <<<"$WITH_A1" || true)"
[ -z "$OTHERS" ] || fail "an email other than the on-hold one carries the address: $OTHERS"
MAILS="$(docker exec ltrpay-wp sh -c 'ls /var/www/html/wp-content/uploads/ltrpay-mails/')"
grep -q -e '-customer_processing_order\.txt$' -e '-customer_completed_order\.txt$' <<<"$MAILS" || fail "no paid order email was captured: $MAILS"
TO_PAY="$(mails_with "To pay, send exactly")"
PAID_TO_PAY="$(grep -e '-customer_processing_order\.txt$' -e '-customer_completed_order\.txt$' <<<"$TO_PAY" || true)"
[ -z "$PAID_TO_PAY" ] || fail "a paid order's email asks the customer to pay: $PAID_TO_PAY"
echo "ok   the on-hold email has the details; the paid order's email does not ask to pay"

say "forged, stale and replayed webhooks"
post_hook() { # post_hook <secret> <timestamp> <event id> -> HTTP status and body
  local body sig
  body="{\"id\":\"$3\",\"type\":\"invoice.status\",\"created\":$2,\"network\":\"regtest\",\"sequence\":99,\"undone\":false,\"meter\":null,\"previous\":null,\"invoice\":$(shop getinvoice "{\"id\":$I1}")}"
  sig="$(printf '%s' "$2.$body" | openssl dgst -sha256 -hmac "$1" -r | cut -d' ' -f1)"
  curl -sS -o "$E2E_DIR/hook.out" -w '%{http_code}' -H 'Content-Type: application/json' -H "Lataris-Webhook-Id: $3" \
    -H "Lataris-Webhook-Timestamp: $2" -H "Lataris-Webhook-Signature: v1=$sig" -H 'Lataris-Webhook-Attempt: 1' \
    --data "$body" "$SITE/?rest_route=/lataris-pay/v1/webhook"
}
NOW="$(date +%s)"
[ "$(post_hook "$(printf '0%.0s' {1..64})" "$NOW" "ci-$I1-1")" = 401 ] || fail "a forged webhook was not refused"
[ "$(post_hook "$SECRET" $((NOW - 400)) "ci-$I1-2")" = 400 ] || fail "a stale webhook was not refused"
[ "$(post_hook "$SECRET" "$NOW" "ci-$I1-3")" = 200 ] || fail "a genuine webhook was refused: $(cat "$E2E_DIR/hook.out")"
[ "$(post_hook "$SECRET" "$NOW" "ci-$I1-3")" = 200 ] && grep -q duplicate "$E2E_DIR/hook.out" || fail "a replay was acted on"
expect_status "$O1" processing "unchanged, completed once"
[ "$(weval "echo count( array_filter( wc_get_order_notes( array( 'order_id' => $O1 ) ), function ( \$n ) { return 0 === strpos( \$n->content, 'Paid:' ); } ) );")" = 1 ] || fail "completed more than once"
echo "ok   forged 401, stale 400, replay not acted on"

say "underpayment, then the rest"
O2="$(place "$PRODUCT")"
A2="$(meta_of "$O2" _ltrpay_address)"
pay "$A2" 1.4 >/dev/null; mine 1
wait_for "order $O2 underpaid" 60 is_state "$O2" underpaid
expect_status "$O2" on-hold "underpaid"
pay "$A2" 0.1 >/dev/null; mine 1
wait_for "order $O2 paid" 60 is_status "$O2" processing
expect_status "$O2" processing "paid after the top-up"

say "overpayment"
O3="$(place "$PRODUCT")"
pay "$(meta_of "$O3" _ltrpay_address)" 2 >/dev/null; mine 1
wait_for "order $O3 paid" 60 is_status "$O3" processing
weval "foreach ( wc_get_order_notes( array( 'order_id' => $O3 ) ) as \$n ) { if ( 0 === strpos( \$n->content, 'Overpaid by 0.5 LTR' ) ) { exit( 0 ); } } exit( 1 );" || fail "no overpayment note"
echo "ok   overpaid: paid, with a note of the difference"

say "expiry, then a late payment"
wp option update ltrpay_ci_expiry 15
O4="$(place "$PRODUCT")"
wp option delete ltrpay_ci_expiry
A4="$(meta_of "$O4" _ltrpay_address)"
KEY4="$(weval "echo wc_get_order($O4)->get_order_key();")"
sleep 20
# The customer's open order page asks for the state; the wallet's expiry webhook also arrives.
poke_cancelled() { curl -sS "$SITE/?rest_route=/lataris-pay/v1/order-status&order=$O4&key=$KEY4" >/dev/null; is_status "$O4" cancelled; }
wait_for "order $O4 cancelled" 60 poke_cancelled
expect_status "$O4" cancelled "expired unpaid"
[ "$(curl -sS "$SITE/?rest_route=/lataris-pay/v1/order-status&order=$O4&key=wrong" -o /dev/null -w '%{http_code}')" != 200 ] || fail "the status route answered without the order key"
pay "$A4" 1.5 >/dev/null; mine 1
wait_for "order $O4 held" 60 is_status "$O4" on-hold
sleep 3
expect_status "$O4" on-hold "a late payment is left to the merchant"
expect_meta "$O4" _ltrpay_state late

say "a payment removed by a reorganisation, then mined again"
O5="$(place "$DEAR")"
pay "$(meta_of "$O5" _ltrpay_address)" 3 >/dev/null; mine 1
wait_for "order $O5 paid" 60 is_status "$O5" processing
node invalidateblock "[$(node getbestblockhash)]" >/dev/null
wait_for "order $O5 held after the reorganisation" 60 is_status "$O5" on-hold
expect_meta "$O5" _ltrpay_state reversed
mine 1
wait_for "order $O5 paid again" 60 is_status "$O5" processing
expect_status "$O5" processing "paid again once back in a block"

say "a lost webhook: the scheduled check completes the order"
weval '$c = get_option( "lataris_pay_connection" ); $c["webhook_secret"] = str_repeat( "0", 64 ); update_option( "lataris_pay_connection", $c, false );'
O6="$(place "$PRODUCT")"
pay "$(meta_of "$O6" _ltrpay_address)" 1.5 >/dev/null; mine 1
sleep 5
expect_status "$O6" on-hold "the webhook was refused (wrong secret on purpose)"
weval "\$o = wc_get_order($O6); \$o->update_meta_data( '_ltrpay_next_check', '0' ); \$o->save();"
# The recurring action runs once a minute; run what is due until it has come round.
sweep_paid() { wp action-scheduler run --hooks=lataris_pay_sweep >/dev/null; is_status "$O6" processing; }
wait_for "the scheduled check" 150 sweep_paid
expect_status "$O6" processing "paid by the scheduled check"
weval "\$c = get_option( 'lataris_pay_connection' ); \$c['webhook_secret'] = '$SECRET'; update_option( 'lataris_pay_connection', \$c, false );"

say "the customer's order page, the admin pages, and nothing secret in them or in the logs"
COOKIE="$(cut -d: -f2 "$E2E_DIR/shop/.cookie")"
no_secret() { ! grep -q -F -e "$COOKIE" -e "$SECRET" "$1" || fail "a secret is in $2"; }
# An order waiting for payment: its page shows the payment box, with the address and the QR code.
O7="$(place "$PRODUCT")"
A7="$(meta_of "$O7" _ltrpay_address)"
KEY7="$(weval "echo wc_get_order($O7)->get_order_key();")"
received_url() { weval "echo wc_get_order($1)->get_checkout_order_received_url();"; }
curl -sS "$(received_url "$O7")" -o "$E2E_DIR/page-awaiting.html"
grep -q 'class="ltrpay-box"' "$E2E_DIR/page-awaiting.html" || fail "the order page has no payment box (order $O7, key $KEY7)"
grep -q -F "$A7" "$E2E_DIR/page-awaiting.html" || fail "the payment box does not show the address"
grep -q '<svg' "$E2E_DIR/page-awaiting.html" || fail "the payment box has no QR code"
no_secret "$E2E_DIR/page-awaiting.html" "the order page of an order waiting for payment"
curl -sS "$(received_url "$O1")" -o "$E2E_DIR/page-paid.html"
grep -q 'class="ltrpay-box"' "$E2E_DIR/page-paid.html" || fail "the paid order's page has no payment box"
! grep -q -F "$A1" "$E2E_DIR/page-paid.html" || fail "the paid order's page still shows where to pay"
no_secret "$E2E_DIR/page-paid.html" "the order page of a paid order"
echo "ok   the order page shows the payment box (address, QR code) while waiting, and no secret"
# The administrator's pages, after a real login.
JAR="$E2E_DIR/admin.jar"
curl -sS -c "$JAR" -b 'wordpress_test_cookie=WP%20Cookie%20check' -o /dev/null --data-urlencode log=admin \
  --data-urlencode pwd=admin --data-urlencode testcookie=1 --data-urlencode "redirect_to=$SITE/wp-admin/" "$SITE/wp-login.php"
curl -sS -b "$JAR" "$SITE/wp-admin/admin.php?page=lataris-pay-connection" -o "$E2E_DIR/admin-connection.html"
grep -q 'Lataris connection' "$E2E_DIR/admin-connection.html" || fail "the connection page did not open as the administrator"
grep -q 'Stored; leave empty to keep it' "$E2E_DIR/admin-connection.html" || fail "the connection page does not say the credential is stored"
no_secret "$E2E_DIR/admin-connection.html" "the connection page"
curl -sS -b "$JAR" "$(weval "echo wc_get_order($O1)->get_edit_order_url();")" -o "$E2E_DIR/admin-order.html"
grep -q 'Payment in LTR' "$E2E_DIR/admin-order.html" || fail "the order's edit page has no LTR box"
no_secret "$E2E_DIR/admin-order.html" "the order's edit page"
echo "ok   the connection page and the order's edit page open as the administrator, with no secret"
for f in $(docker exec ltrpay-wp sh -c 'ls /var/www/html/wp-content/uploads/wc-logs/ 2>/dev/null' || true); do
  docker exec ltrpay-wp cat "/var/www/html/wp-content/uploads/wc-logs/$f" >>"$E2E_DIR/wc-logs.txt"
done
touch "$E2E_DIR/wc-logs.txt"
! grep -q -e "$COOKIE" -e "$SECRET" "$E2E_DIR/wc-logs.txt" || fail "a secret is in the WooCommerce log"
docker exec ltrpay-wp sh -c 'cat /var/www/html/wp-content/uploads/ltrpay-mails/*.txt' >"$E2E_DIR/mails.txt" 2>/dev/null || true
no_secret "$E2E_DIR/mails.txt" "an email"
echo "ok   no secret in the logs or the emails"

say "all end-to-end checks passed (HPOS=$HPOS)"
