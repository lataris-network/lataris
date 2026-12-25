<?php
/**
 * The WordPress layer's order flow, on in-memory stand-ins for WordPress and WooCommerce
 * (wp-stubs.php) and the fake wallet service: checkout, the webhook route, the scheduled check,
 * the status route and the customer's view. The real WordPress and WooCommerce run in the CI
 * workflow (.github/workflows/woocommerce.yml).
 *
 * @package LatarisPay
 */

use LatarisPay\Core\PaymentPolicy as P;
use LatarisPay\Core\WebhookVerifier;
use LatarisPay\WP\CheckoutError;
use LatarisPay\WP\ConnectionPage;
use LatarisPay\WP\Gateway;
use LatarisPay\WP\Orders;
use LatarisPay\WP\PaymentBox;
use LatarisPay\WP\Rest;
use LatarisPay\WP\Scheduler;
use LatarisPay\WP\Settings;

require_once __DIR__ . '/wp-stubs.php';

const F_SECRET = 'cd' . 'cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd';

/**
 * A connected regtest shop with a fake wallet.
 *
 * @param string $level The merchant's level.
 */
function shop( string $level = 'everyday' ): FakeWallet {
	WPS::reset();
	$GLOBALS['wpdb']->rows = array();
	update_option(
		Settings::OPTION,
		array(
			'url'             => 'http://127.0.0.1:47534/',
			'network'         => 'regtest',
			'credential_mode' => 'value',
			'credential'      => '__cookie__:' . str_repeat( 'ef', 32 ),
			'webhook_secret'  => F_SECRET,
		)
	);
	update_option(
		Settings::GATEWAY_OPTION,
		array(
			'enabled'        => 'yes',
			'level'          => $level,
			'expiry_minutes' => '30',
		)
	);
	WPS::$wallet = new FakeWallet();
	WPS::$wallet->at_tip = true;
	return WPS::$wallet;
}

/**
 * The wallet's invoice for order 12, current (created now, open 30 minutes).
 *
 * @param array<string,mixed> $o Overrides for inv().
 */
function cur( array $o = array() ): array {
	$now     = time();
	$o['id'] = $o['id'] ?? 7;
	$o['raw'] = array_merge(
		array(
			'created' => $now,
			'expires' => $now + 1800,
		),
		$o['raw'] ?? array()
	);
	return inv( $o );
}

/**
 * A signed webhook request for an invoice.
 *
 * @param array<string,mixed> $invoice The invoice JSON.
 * @param int                 $seq     Sequence number.
 * @param string              $secret  Signing secret.
 */
function hook( array $invoice, int $seq, string $secret = F_SECRET ): WP_REST_Request {
	$id   = 'w1-' . $invoice['id'] . '-' . $seq;
	$body = json_encode(
		array(
			'id'       => $id,
			'type'     => 'invoice.status',
			'created'  => time(),
			'network'  => 'regtest',
			'sequence' => $seq,
			'undone'   => false,
			'meter'    => null,
			'previous' => null,
			'invoice'  => $invoice,
		)
	);
	$ts             = (string) time();
	$r              = new WP_REST_Request();
	$r->body        = $body;
	$r->headers     = array(
		'lataris-webhook-id'        => $id,
		'lataris-webhook-timestamp' => $ts,
		'lataris-webhook-signature' => 'v1=' . WebhookVerifier::signature( $secret, $ts, $body ),
	);
	return $r;
}

/** Place order 12 (1.5 LTR) through the gateway; returns the order. */
function place( FakeWallet $w, ?array $answer = null ): WC_Order {
	$order        = new WC_Order( 12 );
	$order->total = '1.50';
	if ( null !== $answer ) {
		$w->result( $answer );
	}
	$order->result = ( new Gateway() )->process_payment( 12 );
	return $order;
}

test(
	'checkout makes one payment request for the exact amount and keeps it on the order',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		same( 'success', $order->result['result'], 'checkout succeeds' );
		same( 'on-hold', $order->status, 'the order waits on hold' );
		$req = json_decode( $w->requests[0]['body'], true );
		same( '1.5', $req['params']['amount'], 'the exact amount, as a decimal string' );
		same( 1800, $req['params']['expires_in'], 'the time to pay from the settings' );
		same( 'Order 12 at Test Shop', $req['params']['label'], 'the label names the order and shop' );
		same( '7', $order->saved_meta[ Orders::META_INVOICE ], 'invoice number stored' );
		same( W_ADDR, $order->saved_meta[ Orders::META_ADDRESS ], 'address stored' );
		same( '150000000', $order->saved_meta[ Orders::META_UNITS ], 'amount in units stored' );
		same( P::AWAITING, $order->saved_meta[ Orders::META_STATE ], 'awaiting payment' );
		same( 'on-hold', $order->saved_meta[ Orders::META_SET_STATUS ], 'the status the plugin set is remembered' );
		same( '1', $order->saved_meta[ Orders::META_OPEN ], 'watched by the scheduled check' );
		check( WPS::$cart_emptied, 'the cart is emptied' );
		same( array(), $GLOBALS['wpdb']->rows, 'the lock is released' );
		$view = PaymentBox::view( $order );
		same( 'awaiting', $view['stage'], 'the customer is asked to pay' );
		same( 150000000, $view['units'], 'the customer sees the whole amount' );
		check( false === strpos( implode( ' ', $order->notes ), 'ef' . 'efef' ), 'no credential in the notes' );
	}
);

test(
	'checkout with the wallet service unreachable creates no payment request and says so',
	static function (): void {
		$w     = shop();
		$order = place( $w );
		same( 'failure', $order->result['result'], 'checkout fails' );
		same( 'pending', $order->status, 'the order stays pending, as WooCommerce left it' );
		same( array(), $order->saved_meta, 'no invoice details on the order' );
		same( 'error', WPS::$notices[0][0] ?? '', 'the customer gets an error notice' );
		same( 'Payment in LTR is not available right now. Please try again later or choose another payment method.', WPS::$notices[0][1] ?? '', 'in a plain sentence' );
		check( ! WPS::$cart_emptied, 'the cart is kept' );
		check( false !== strpos( $order->notes[0] ?? '', 'could not be reached' ), 'the merchant sees why in a note' );
		same( array(), $GLOBALS['wpdb']->rows, 'the lock is released' );
		check( false === strpos( implode( "\n", WPS::$log ), 'efef' ), 'no credential in the log' );
	}
);

test(
	'checkout refuses a wallet answer that does not match the order, and a total it cannot convert',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur( array( 'units' => 150000001 ) ) );
		same( 'failure', $order->result['result'], 'another amount: refused' );
		same( array(), $order->saved_meta, 'nothing kept' );
		$w            = shop();
		$order        = new WC_Order( 13 );
		$order->total = '1.123456789';
		$r            = ( new Gateway() )->process_payment( 13 );
		same( 'failure', $r['result'], 'finer than a unit: refused before asking the wallet' );
		same( array(), $w->requests, 'the wallet was not asked' );
		$w               = shop();
		$order           = new WC_Order( 14 );
		$order->currency = 'EUR';
		$r               = ( new Gateway() )->process_payment( 14 );
		same( 'failure', $r['result'], 'another currency with no rate: refused' );
	}
);

test(
	'a fixed rate is applied at checkout, rounded up, and stored on the order',
	static function (): void {
		$w = shop();
		update_option( Settings::GATEWAY_OPTION, array( 'enabled' => 'yes', 'rate' => '0.3', 'rate_currency' => 'EUR' ) );
		$order           = new WC_Order( 15 );
		$order->currency = 'EUR';
		$order->total    = '10.00';
		$w->result( cur( array( 'units' => 3333333334 ) ) );
		$r = ( new Gateway() )->process_payment( 15 );
		same( 'success', $r['result'], 'accepted' );
		same( '33.33333334', json_decode( $w->requests[0]['body'], true )['params']['amount'], '10 / 0.3 rounded up to the unit' );
		same( '0.3', $order->saved_meta[ Orders::META_RATE ], 'the rate is stored' );
		same( '10.00 EUR', $order->saved_meta[ Orders::META_TOTAL ], 'the shop total is stored' );
	}
);

test(
	'a genuine webhook completes the order after a fresh read; a replay or a forgery changes nothing',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$paid  = cur( paid( 1 ) );
		// Forged: signed with another secret. Nothing is read from the wallet.
		$before = count( $w->requests );
		$r      = Rest::webhook( hook( $paid, 1, str_repeat( '0', 64 ) ) );
		same( 401, $r->status, 'forged: refused' );
		same( $before, count( $w->requests ), 'forged: the wallet is not even asked' );
		same( 'on-hold', $order->status, 'forged: not paid' );
		// Genuine, but the wallet now says it is not paid: the body is not trusted.
		$w->result( cur() );
		$r = Rest::webhook( hook( $paid, 2 ) );
		same( 200, $r->status, 'genuine event handled' );
		same( 'on-hold', $order->status, 'the claim in the body is not acted on: the wallet says unpaid' );
		// Genuine, and the wallet confirms it with work on top.
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		$r = Rest::webhook( hook( $paid, 3 ) );
		same( 200, $r->status, 'handled' );
		same( 'processing', $order->status, 'paid' );
		same( W_TX1, $order->transaction, 'the transaction is recorded' );
		same( 1, $order->paid_calls, 'completed once' );
		// The same event again (a retry): already handled.
		$before = count( $w->requests );
		$r      = Rest::webhook( hook( $paid, 3 ) );
		same( 'duplicate', $r->data['result'], 'replay: not acted on' );
		same( $before, count( $w->requests ), 'replay: the wallet is not asked' );
		// A new event with the same news: read again, nothing changes, never completed twice.
		$w->result( cur( paid( 2 ) ) );
		$w->result( work( 2, 4 ) );
		Rest::webhook( hook( cur( paid( 2 ) ), 4 ) );
		same( 1, $order->paid_calls, 'idempotent: still completed once' );
		same( 'paid', $order->saved_meta[ Orders::META_STATE ], 'paid' );
		same( 'paid', PaymentBox::view( $order )['stage'], 'the customer sees it confirmed' );
	}
);

test(
	'a webhook the wallet cannot be asked about is retried, not acknowledged',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$r     = Rest::webhook( hook( cur( paid( 1 ) ), 1 ) );
		same( 503, $r->status, 'asks the wallet service to retry' );
		same( 'on-hold', $order->status, 'nothing changed' );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		$r = Rest::webhook( hook( cur( paid( 1 ) ), 1 ) );
		same( 200, $r->status, 'the retry of the same event is processed' );
		same( 'processing', $order->status, 'paid on the retry' );
	}
);

test(
	'webhooks for invoices that are not this shop\'s orders are acknowledged and ignored',
	static function (): void {
		$w = shop();
		place( $w, cur() );
		$r = Rest::webhook( hook( cur( array( 'id' => 8, 'address' => W_ADDR2 ) ), 1 ) );
		same( 'no_order', $r->data['result'], 'ignored' );
		// Same number, other address (numbers restart after a wallet restore).
		$r = Rest::webhook( hook( cur( array( 'id' => 7, 'address' => W_ADDR2 ) ), 2 ) );
		same( 'no_order', $r->data['result'], 'the number alone does not find the order' );
	}
);

test(
	'the scheduled check pays an order whose webhook never came, and waits for confirmations',
	static function (): void {
		$w     = shop( 'large' );
		$order = place( $w, cur() );
		$order->meta[ Orders::META_NEXT ] = '0';
		$w->result( cur( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ) );
		Scheduler::sweep();
		same( 'seen', $order->saved_meta[ Orders::META_STATE ], 'seen in the mempool' );
		same( 'on-hold', $order->status, 'not paid' );
		same( 'seen', PaymentBox::view( $order )['stage'], 'the customer sees it was seen' );
		$order->meta[ Orders::META_NEXT ] = '0';
		$w->result( cur( paid( 3 ) ) );
		Scheduler::sweep();
		same( 'on-hold', $order->status, '3 of 6 confirmations: not paid' );
		same( 'confirming', PaymentBox::view( $order )['stage'], 'the customer sees it being confirmed' );
		Scheduler::sweep();
		same( 0, count( $w->answers ), 'not due again yet: the wallet is not asked' );
		$order->meta[ Orders::META_NEXT ] = '0';
		$w->result( cur( paid( 6 ) ) );
		foreach ( range( 1, 1 ) as $i ) {
			$w->result( work( 6, 12 ) );
		}
		Scheduler::sweep();
		same( 'processing', $order->status, '6 confirmations: paid' );
	}
);

test(
	'underpayment holds the order and asks the customer for the rest; expiry cancels; a late payment is left to the merchant',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$w->result( cur( array( 'status' => 'underpaid', 'received' => 100000000, 'confirmations' => 1, 'txids' => array( W_TX1 ) ) ) );
		Orders::check( 12, 'test' );
		same( 'underpaid', $order->saved_meta[ Orders::META_STATE ], 'underpaid' );
		same( 'on-hold', $order->status, 'held' );
		$view = PaymentBox::view( $order );
		same( 'underpaid', $view['stage'], 'the customer is told' );
		same( 50000000, $view['units'], 'the customer is asked for the remaining 0.5 LTR' );

		$w     = shop();
		$order = place( $w, cur() );
		$w->result( cur( array( 'status' => 'expired' ) ) );
		Orders::check( 12, 'test' );
		same( 'cancelled', $order->status, 'expired unpaid: cancelled' );
		same( 'expired', PaymentBox::view( $order )['stage'], 'the customer is told' );
		$w->result( cur( paid( 1, array( 'late' => true ) ) ) );
		Orders::check( 12, 'test' );
		same( 'on-hold', $order->status, 'a late payment: on hold for the merchant' );
		same( 0, $order->paid_calls, 'never completed' );
		same( 'review', PaymentBox::view( $order )['stage'], 'the customer is told the shop reviews it' );
	}
);

test(
	'a payment that leaves the chain after the order was paid puts the order on hold',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'processing', $order->status, 'paid' );
		$w->result( cur( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ) );
		Orders::check( 12, 'test' );
		same( 'on-hold', $order->status, 'back on hold' );
		same( 'reversed', $order->saved_meta[ Orders::META_STATE ], 'reversed' );
		check( false !== strpos( end( $order->notes ), 'Do not ship' ), 'the merchant is warned' );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'processing', $order->status, 'paid again once it is back in a block' );
	}
);

test(
	'a status the merchant set by hand is never overridden',
	static function (): void {
		$w             = shop();
		$order         = place( $w, cur() );
		$order->status = 'cancelled'; // The merchant cancelled it.
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'cancelled', $order->status, 'left as the merchant set it' );
		same( 0, $order->paid_calls, 'not completed' );
		check( false !== strpos( end( $order->notes ), 'changed by hand' ), 'the merchant is told in a note' );
	}
);

test(
	'only one check acts on an order at a time',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$GLOBALS['wpdb']->rows['ltrpay_lock_order_12'] = (string) ( time() + 60 );
		same( false, Orders::check( 12, 'test' ), 'another check holds the order' );
		same( 0, count( $w->requests ) - 1, 'the wallet was not asked' );
		$GLOBALS['wpdb']->rows['ltrpay_lock_order_12'] = (string) ( time() - 1 );
		$w->result( cur() );
		same( true, Orders::check( 12, 'test' ), 'a stale lock is taken over' );
	}
);

test(
	'the status route answers only with the order key',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$req   = new WP_REST_Request();
		$req->params = array( 'order' => 12, 'key' => 'wc_order_wrong' );
		same( false, Rest::can_see( $req ), 'a wrong key is refused' );
		$req->params = array( 'order' => 12, 'key' => 'wc_order_abc123' );
		same( true, Rest::can_see( $req ), 'the order key is accepted' );
		$order->meta[ Orders::META_CHECKED ] = '0';
		$w->result( cur() );
		$r = Rest::status( $req );
		same( 'awaiting', $r->data['stage'], 'the stage' );
		same( array( 'stage', 'message' ), array_keys( $r->data ), 'nothing else is sent' );
		$r = Rest::status( $req );
		same( 0, count( $w->answers ), 'a second request within 15 seconds does not ask the wallet again' );
	}
);

test(
	'the cookie file is read only from a file named .cookie holding a cookie',
	static function (): void {
		$dir = sys_get_temp_dir() . '/ltrpay-test-' . getmypid();
		@mkdir( $dir );
		file_put_contents( $dir . '/.cookie', '__cookie__:' . str_repeat( '0a', 32 ) . "\n" );
		file_put_contents( $dir . '/other', '__cookie__:' . str_repeat( '0a', 32 ) );
		same( '__cookie__:' . str_repeat( '0a', 32 ), Settings::read_cookie( $dir . '/.cookie' ), 'read' );
		throws( \LatarisPay\Core\WalletException::class, static fn() => Settings::read_cookie( $dir . '/other' ), 'another name' );
		throws( \LatarisPay\Core\WalletException::class, static fn() => Settings::read_cookie( 'relative/.cookie' ), 'a relative path' );
		file_put_contents( $dir . '/.cookie', 'root:hunter2' );
		throws( \LatarisPay\Core\WalletException::class, static fn() => Settings::read_cookie( $dir . '/.cookie' ), 'not a cookie' );
		unlink( $dir . '/.cookie' );
		unlink( $dir . '/other' );
		rmdir( $dir );
	}
);

test(
	'a second checkout of the same order reuses its open payment request only for the same total',
	static function (): void {
		$w             = shop();
		$order         = place( $w, cur() );
		$order->status = 'pending'; // Back to pending payment, as by the "pay for order" page.
		$r             = ( new Gateway() )->process_payment( 12 );
		same( 'success', $r['result'], 'same total: the open request is reused' );
		same( 1, count( $w->requests ), 'no second payment request' );
		same( 'on-hold', $order->status, 'waiting on hold again' );
		$order->status = 'pending';
		$order->total  = '2.00'; // The merchant changed the order.
		$r             = ( new Gateway() )->process_payment( 12 );
		same( 'failure', $r['result'], 'another total: refused' );
		same( 1, count( $w->requests ), 'still no second payment request' );
	}
);

test(
	'a fixed rate applies only to orders in the currency it was set in',
	static function (): void {
		$w = shop();
		update_option( 'woocommerce_currency', 'EUR' );
		update_option( Settings::GATEWAY_OPTION, array( 'enabled' => 'yes', 'rate' => '0.25', 'rate_currency' => 'EUR' ) );
		// A currency switcher shows the shop in JPY: the EUR rate must not be applied to a JPY total.
		$order           = new WC_Order( 40 );
		$order->currency = 'JPY';
		$order->total    = '10000';
		$r               = ( new Gateway() )->process_payment( 40 );
		same( 'failure', $r['result'], 'a JPY order with an EUR rate is refused' );
		same( array(), $w->requests, 'the wallet is not asked' );
		WPS::$currency = 'JPY';
		same( false, ( new Gateway() )->is_available(), 'not offered while the shop shows JPY' );
		WPS::$currency = 'EUR';
		same( true, ( new Gateway() )->is_available(), 'offered in EUR' );
		$order           = new WC_Order( 41 );
		$order->currency = 'EUR';
		$order->total    = '10.00';
		$w->result( cur( array( 'units' => 4000000000 ) ) );
		$r = ( new Gateway() )->process_payment( 41 );
		same( 'success', $r['result'], 'an EUR order is accepted' );
		// A rate saved before its currency was recorded is not used at all.
		update_option( Settings::GATEWAY_OPTION, array( 'enabled' => 'yes', 'rate' => '0.25' ) );
		same( false, ( new Gateway() )->is_available(), 'a rate without its currency: not offered' );
		$order           = new WC_Order( 42 );
		$order->currency = 'EUR';
		same( 'failure', ( new Gateway() )->process_payment( 42 )['result'], 'a rate without its currency: refused' );
	}
);

test(
	'saving the rate records the shop currency; a changed base currency asks for the rate again',
	static function (): void {
		shop();
		update_option( 'woocommerce_currency', 'EUR' );
		$g = new Gateway();
		same( '0.25', $g->validate_rate_field( 'rate', '0.25' ), 'the rate is kept' );
		same( 'EUR', $g->validate_rate_currency_field( 'rate_currency', 'USD' ), 'its currency is the shop currency, whatever was posted' );
		update_option( Settings::GATEWAY_OPTION, array( 'enabled' => 'yes', 'rate' => '0.25', 'rate_currency' => 'EUR' ) );
		update_option( 'woocommerce_currency', 'USD' );
		$g = new Gateway();
		same( '', $g->validate_rate_field( 'rate', '0.25' ), 'the same number saved for USD is not taken as a USD rate' );
		same( 1, count( WPS::$admin_errors ), 'the merchant is told to enter the rate again' );
		same( '0.3', $g->validate_rate_field( 'rate', '0.3' ), 'a new rate is accepted' );
	}
);

/** An order whose PHP request dies right after payment_complete() has saved it. */
class DyingOrder extends WC_Order {
	public $die = true;
	public function payment_complete( $t = '' ) {
		$r = parent::payment_complete( $t );
		if ( $this->die ) {
			throw new RuntimeException( 'the request died here' );
		}
		return $r;
	}
}

test(
	'the email sent when the order is paid never asks the customer to pay',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		check( isset( $order->emails[0] ) && 'on-hold' === $order->emails[0][0] && false !== strpos( $order->emails[0][1], 'To pay, send exactly 1.5 LTR' ), 'the on-hold email carries the payment details' );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Rest::webhook( hook( cur( paid( 1 ) ), 1 ) );
		same( 'processing', $order->status, 'paid' );
		foreach ( $order->emails as list( $status, $text ) ) {
			if ( 'on-hold' !== $status ) {
				check( false === strpos( $text, 'To pay' ), 'no payment details in the ' . $status . ' email' );
			}
		}
		$saves = array_values( array_filter( $order->status_saves, static fn( $s ) => 'processing' === $s[0] ) );
		same( P::PAID, $saves[0][1][ Orders::META_STATE ] ?? '', 'the paid state is saved with the paid status' );
		// Even an on-hold email sent later (a reorganisation) gives no details for a paid order.
		ob_start();
		PaymentBox::email( $order, false, true, (object) array( 'id' => 'customer_processing_order' ) );
		same( '', ob_get_clean(), 'no details outside the on-hold email' );
	}
);

test(
	'a request that dies right after payment_complete leaves an order the next check handles',
	static function (): void {
		$w            = shop();
		$order        = new DyingOrder( 12 );
		$order->total = '1.50';
		$w->result( cur() );
		( new Gateway() )->process_payment( 12 );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		try {
			Orders::check( 12, 'test' );
		} catch ( RuntimeException $e ) {
			unset( $e ); // The request died.
		}
		$order->meta = $order->saved_meta; // What the next request loads.
		$order->die  = false;
		same( 'processing', $order->status, 'paid' );
		same( P::PAID, $order->get_meta( Orders::META_STATE ), 'the plugin knows it is paid' );
		same( 'paid', PaymentBox::view( $order )['stage'], 'the customer sees it paid' );
		// A reorganisation then still puts the order on hold: the status is still the plugin's.
		$w->result( cur( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ) );
		Orders::check( 12, 'test' );
		same( 'on-hold', $order->status, 'held after the reorganisation' );
		same( 1, $order->paid_calls, 'completed once' );
	}
);

test(
	'a top-up after the expiry leaves the order on hold for the merchant',
	static function (): void {
		$w       = shop();
		$order   = place( $w, cur() );
		$expires = (int) $order->get_meta( Orders::META_EXPIRES );
		$w->result( cur( array( 'status' => 'underpaid', 'received' => 100000000, 'confirmations' => 1, 'txids' => array( W_TX1 ) ) ) );
		Orders::check( 12, 'test' );
		same( 'underpaid', $order->get_meta( Orders::META_STATE ), 'underpaid' );
		// The expiry passes; the rest arrives later.
		$order->meta[ Orders::META_EXPIRES ] = (string) ( time() - 7200 );
		$w->result(
			cur(
				array(
					'status'        => 'paid',
					'received'      => 150000000,
					'confirmations' => 1,
					'txids'         => array( W_TX1, W_TX2 ),
					'raw'           => array( 'created' => time() - 9000, 'expires' => time() - 7200 ),
				)
			)
		);
		$w->result( work( 2, 4, true, 'confirmed', array( 'value' => 100000000, 'time' => time() - 8000 ) ) );
		$w->result( work( 1, 2, true, 'confirmed', array( 'value' => 50000000, 'time' => time() - 60 ) ) );
		Orders::check( 12, 'test' );
		same( 'on-hold', $order->status, 'on hold' );
		same( 0, $order->paid_calls, 'never completed' );
		same( 'late', $order->get_meta( Orders::META_STATE ), 'late, for the merchant' );
		same( 'review', PaymentBox::view( $order )['stage'], 'the customer is told the shop reviews it' );
		unset( $expires );
	}
);

/**
 * An order with an invoice, as the plugin leaves it, without going through checkout.
 *
 * @param int                  $id   Order id.
 * @param array<string,string> $meta Meta overrides.
 */
function stored_order( int $id, array $meta ): WC_Order {
	$o         = new WC_Order( $id );
	$o->status = 'on-hold';
	$meta     += array(
		Orders::META_INVOICE    => '1',
		Orders::META_ADDRESS    => W_ADDR,
		Orders::META_UNITS      => '150000000',
		Orders::META_NETWORK    => 'regtest',
		Orders::META_STATE      => P::PAID,
		Orders::META_TARGET     => P::PAID,
		Orders::META_SET_STATUS => 'on-hold',
		Orders::META_OPEN       => '1',
		Orders::META_NEXT       => '0',
		Orders::META_UNTIL      => (string) ( time() + 9999 ),
		Orders::META_EXPIRES    => (string) ( time() + 1800 ),
	);
	foreach ( $meta as $k => $v ) {
		$o->update_meta_data( $k, $v );
	}
	$o->save();
	return $o;
}

test(
	'orders whose check keeps failing back off, close in a stated way, and never starve the others',
	static function (): void {
		$w = shop();
		// After a wallet restore, every old invoice number names another invoice.
		for ( $id = 100; $id < 130; $id++ ) {
			stored_order( $id, array( Orders::META_INVOICE => (string) ( $id - 99 ), Orders::META_UNTIL => (string) ( $id < 110 ? 1 : time() + 9999 ) ) );
		}
		$new = stored_order( 200, array( Orders::META_INVOICE => '50', Orders::META_STATE => P::AWAITING, Orders::META_TARGET => P::AWAITING ) );
		$w->fallback = static function ( array $req ): array {
			$id     = (int) ( $req['params']['id'] ?? 0 );
			$answer = 50 === $id ? cur( array( 'id' => 50 ) ) : cur( array( 'id' => $id, 'address' => W_ADDR2 ) );
			return array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => $answer ) ) );
		};
		$a_minute_passes = static function (): void {
			foreach ( WPS::$orders as $o ) {
				if ( (int) $o->get_meta( Orders::META_NEXT ) > 0 ) {
					$o->meta[ Orders::META_NEXT ] = (string) ( (int) $o->meta[ Orders::META_NEXT ] - 61 );
				}
			}
		};
		Scheduler::sweep();
		$a_minute_passes();
		Scheduler::sweep();
		$a_minute_passes();
		Scheduler::sweep();
		check( '' !== $new->get_meta( Orders::META_CHECKED ), 'the new order is reached within the first sweeps' );
		same( 32, count( $w->requests ), 'every order asked once, the healthy new one again a minute later: failing ones wait before the next try' );
		same( '0', WPS::$orders[100]->get_meta( Orders::META_OPEN ), 'an order past its watch window is closed when its check fails' );
		check( false !== strpos( implode( ' ', WPS::$orders[100]->notes ), 'no longer checked' ), 'with a note saying so' );
		same( '1', WPS::$orders[120]->get_meta( Orders::META_OPEN ), 'one inside its window stays open' );
		check( (int) WPS::$orders[120]->get_meta( Orders::META_NEXT ) >= time() + 110, 'and is tried again only after a wait' );
		// The wallet keeps answering that it holds another invoice: closed after a stated number of tries.
		$o = WPS::$orders[121];
		for ( $i = 0; $i < 10 && '1' === $o->get_meta( Orders::META_OPEN ); $i++ ) {
			Orders::check( 121, 'test' );
		}
		same( '0', $o->get_meta( Orders::META_OPEN ), 'closed' );
		same( 6, (int) $o->get_meta( Orders::META_FAILURES ), 'after six answers that the wallet holds another invoice' );
		check( false !== strpos( implode( ' ', $o->notes ), 'no longer has this payment request' ), 'with a note saying the wallet no longer has it' );
		// A success resets the count.
		$w2 = shop();
		$ok = stored_order( 300, array( Orders::META_FAILURES => '3', Orders::META_STATE => P::AWAITING, Orders::META_TARGET => P::AWAITING ) );
		$w2->result( cur( array( 'id' => 1 ) ) );
		Orders::check( 300, 'test' );
		same( '0', $ok->get_meta( Orders::META_FAILURES ), 'a successful check resets the failures' );
	}
);

test(
	'an order whose time to pay ends while the wallet has no node waits, however often it is checked, and is settled by what the chain says',
	static function (): void {
		foreach ( array( 'processing', 'cancelled' ) as $end ) {
			$w         = shop();
			$order     = place( $w, cur() );
			$w->at_tip = false;
			$error     = 'connection refused';
			$invoice   = cur( array( 'status' => 'expired' ) );
			$w->fallback = static function ( array $req ) use ( &$error, &$invoice ): array {
				$result = array(
					'getinvoice'     => $invoice,
					'getwalletinfo'  => array( 'loaded' => true, 'network' => 'regtest', 'synced_height' => 160, 'node_height' => 160, 'sync_error' => $error, 'rescanning' => false, 'restore_scanning' => false ),
					'gettransaction' => work( 40, 2400 ),
				)[ $req['method'] ];
				return array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => $result ) ) );
			};
			for ( $i = 0; $i < 10; $i++ ) {
				Orders::check( 12, 'test' );
			}
			same( 'on-hold', $order->status, 'ten checks without a node: the order waits' );
			same( '1', $order->get_meta( Orders::META_OPEN ), 'and stays watched' );
			check( false === strpos( implode( ' ', $order->notes ), 'no longer has this payment request' ), 'nobody is told that the wallet lost it' );
			// The node is back.
			$error = null;
			if ( 'processing' === $end ) {
				$invoice = cur( array( 'status' => 'paid', 'received' => 150000000, 'confirmations' => 40, 'txids' => array( W_TX1 ) ) );
			}
			Orders::check( 12, 'test' );
			same( $end, $order->status, 'the node is back: ' . $end );
		}
	}
);

test(
	'a paid order stays as it is while the operator rescans the wallet, however long that takes',
	static function (): void {
		foreach ( array( 'found again', 'gone' ) as $end ) {
			$w     = shop();
			$order = place( $w, cur() );
			$w->result( cur( array( 'status' => 'paid', 'received' => 150000000, 'confirmations' => 40, 'txids' => array( W_TX1 ) ) ) );
			$w->result( work( 40, 2400 ) );
			Orders::check( 12, 'test' );
			same( 'processing', $order->status, 'paid' );
			$notes     = $order->notes;
			$w->at_tip = false;
			$scanning  = true;
			$invoice   = cur( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) );
			$w->fallback = static function ( array $req ) use ( &$scanning, &$invoice ): array {
				$result = array(
					'getinvoice'     => $invoice,
					'getwalletinfo'  => array( 'loaded' => true, 'network' => 'regtest', 'synced_height' => $scanning ? 20 : 160, 'node_height' => 160, 'sync_error' => null, 'rescanning' => $scanning, 'restore_scanning' => false ),
					'gettransaction' => work( 40, 2400 ),
				)[ $req['method'] ] ?? null;
				return array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => $result ) ) );
			};
			for ( $i = 0; $i < 10; $i++ ) {
				Orders::check( 12, 'test' );
			}
			same( 'processing', $order->status, 'ten checks during the scan: still paid' );
			same( P::PAID, $order->get_meta( Orders::META_STATE ), 'and paid to the plugin' );
			same( $notes, $order->notes, 'nothing is written on the order' );
			same( '1', $order->get_meta( Orders::META_OPEN ), 'it stays watched' );
			check( (int) $order->get_meta( Orders::META_NEXT ) <= time() + 300, 'and is looked at again within five minutes' );
			// One answer that the wallet has no such payment request is not the sixth in a row.
			$kept    = $invoice;
			$invoice = null;
			Orders::check( 12, 'test' );
			$invoice = $kept;
			same( '1', $order->get_meta( Orders::META_OPEN ), 'still watched after an answer that cannot be used' );
			// The scan is done.
			$scanning = false;
			if ( 'found again' === $end ) {
				$invoice = cur( array( 'status' => 'paid', 'received' => 150000000, 'confirmations' => 41, 'txids' => array( W_TX1 ) ) );
			}
			Orders::check( 12, 'test' );
			if ( 'found again' === $end ) {
				same( 'processing', $order->status, 'the payment is where it was: paid' );
				same( $notes, $order->notes, 'without a word' );
			} else {
				same( 'on-hold', $order->status, 'the payment is in no block any more: held' );
			}
		}
	}
);

test(
	'the wallet credential never goes through a WordPress proxy, and the bypass covers only the plugin\'s own request',
	static function (): void {
		$w                      = shop();
		WPS::$proxy_configured  = true;
		$opt                    = get_option( Settings::OPTION );
		$opt['url']             = 'http://10.0.0.5:47534/';
		update_option( Settings::OPTION, $opt );
		$w->result( array( 'walletname' => 'shop', 'network' => 'regtest' ) );
		try {
			Settings::client()->wallet_info();
		} catch ( \Throwable $e ) {
			unset( $e ); // Only the transport's proxy decision matters here.
		}
		same( array( 'direct' ), WPS::$proxy, 'the request to the wallet service goes direct, not through the proxy' );
		same( array(), array_filter( WPS::$filters['pre_http_send_through_proxy'] ?? array() ), 'the bypass is removed after the request' );
		// After the request, nothing of the bypass is left for other plugins' requests.
		same( null, apply_filters( 'pre_http_send_through_proxy', null, 'https://updates.example/check', array(), 'http://shop.example' ), 'other requests afterwards: WordPress decides' );
		// While the request runs, the bypass answers only for the wallet's own URL.
		$during = array();
		$w->answers[] = static function ( array $req ) use ( &$during ): array {
			foreach ( array( 'http://10.0.0.5:47534/', 'http://10.0.0.5:47534.evil.example/', 'https://updates.example/' ) as $u ) {
				$during[ $u ] = apply_filters( 'pre_http_send_through_proxy', null, $u, array(), 'http://shop.example' );
			}
			return array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => array( 'walletname' => 'shop', 'network' => 'regtest' ) ) ) );
		};
		try {
			Settings::client()->wallet_info();
		} catch ( \Throwable $e ) {
			unset( $e );
		}
		same( array( 'http://10.0.0.5:47534/' => false, 'http://10.0.0.5:47534.evil.example/' => null, 'https://updates.example/' => null ), $during, 'only the wallet URL bypasses the proxy' );
	}
);

test(
	'two submissions of the same order at once make one payment request: the order is read again under the lock',
	static function (): void {
		$w        = shop();
		$a        = new WC_Order( 12 );
		$a->total = '1.50';
		$b        = clone $a; // The second request loaded the order before the first saved.
		$w->result( cur( array( 'id' => 7 ) ) );
		$w->result( cur( array( 'id' => 8, 'address' => W_ADDR2 ) ) );
		Orders::start( $a );
		Orders::start( $b );
		same( 1, count( $w->requests ), 'createinvoice was called once' );
		same( '7', WPS::$orders[12]->get_meta( Orders::META_INVOICE ), 'the order keeps invoice 7' );
		same( '', $b->get_meta( Orders::META_INVOICE ), 'the stale copy saved nothing over it' );
		// The order's total changed in between: refused, never a second invoice.
		$c        = clone $b;
		$c->total = '2.00';
		throws( CheckoutError::class, static fn() => Orders::start( $c ), 'refused' );
		same( 1, count( $w->requests ), 'still one createinvoice' );
	}
);

test(
	'on a multisite network only a network administrator sets the wallet connection; a cookie file is read only for a wallet on this machine',
	static function (): void {
		shop();
		same( 'manage_options', ConnectionPage::cap(), 'a single site: its administrators' );
		WPS::$multisite = true;
		same( 'manage_network_options', ConnectionPage::cap(), 'a network: network administrators only' );
		$before = get_option( Settings::OPTION );
		try {
			ConnectionPage::save();
			check( false, 'a site administrator is stopped' );
		} catch ( WpDie $e ) {
			check( true, 'a site administrator is stopped' );
		}
		same( $before, get_option( Settings::OPTION ), 'and nothing is saved' );
		foreach ( array( 'test', 'fetch_secret' ) as $action ) {
			throws( WpDie::class, static fn() => ConnectionPage::$action(), $action . ': stopped too' );
		}
		// A cookie file goes only to a wallet service on this machine.
		WPS::$multisite = false;
		$post           = array( 'url' => 'http://10.0.0.5:47534/', 'network' => 'regtest', 'credential_mode' => 'cookie_file', 'cookie_file' => '/var/lib/lataris/shop/.cookie' );
		same( 'cookie_needs_loopback', ConnectionPage::save_result( $post ), 'a cookie file with a wallet elsewhere: refused' );
		same( $before, get_option( Settings::OPTION ), 'not saved' );
		$post['url'] = 'http://127.0.0.1:47534/';
		same( 'saved', ConnectionPage::save_result( $post ), 'with a wallet on this machine: saved' );
		// Even if the stored settings say otherwise, a cookie file is never sent off the machine.
		$dir = sys_get_temp_dir() . '/ltrpay-m6-' . getmypid();
		@mkdir( $dir ); // phpcs:ignore
		file_put_contents( $dir . '/.cookie', '__cookie__:' . str_repeat( '0b', 32 ) );
		$opt                    = get_option( Settings::OPTION );
		$opt['url']             = 'https://wallet.example:47334/';
		$opt['credential_mode'] = 'cookie_file';
		$opt['cookie_file']     = $dir . '/.cookie';
		update_option( Settings::OPTION, $opt );
		throws( \LatarisPay\Core\WalletException::class, static fn() => Settings::credential(), 'stored cookie mode with a remote wallet: the file is not read' );
		$opt['url'] = 'http://127.0.0.1:47534/';
		update_option( Settings::OPTION, $opt );
		same( '__cookie__:' . str_repeat( '0b', 32 ), Settings::credential(), 'on this machine: read' );
		unlink( $dir . '/.cookie' );
		rmdir( $dir );
	}
);

test(
	'a later payment to a paid order\'s address never puts it on hold or completes it twice; a reorganisation restores it without a second payment_complete',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'processing', $order->status, 'paid' );
		same( 1, $order->paid_calls, 'payment_complete once' );
		$w->result( cur( paid( 2, array( 'status' => 'overpaid', 'received' => 150005000, 'txids' => array( W_TX1, W_TX2 ) ) ) ) );
		$w->result( work( 2, 4 ) );
		Orders::check( 12, 'test' );
		same( 'processing', $order->status, 'still processing' );
		check( false !== strpos( end( $order->notes ), 'further payment' ), 'a note for the merchant' );
		// The paying transaction leaves the chain: on hold; then it is mined again.
		$w->result( cur( array( 'status' => 'underpaid', 'received' => 150005000, 'unconfirmed' => 150000000, 'confirmations' => 2, 'txids' => array( W_TX1, W_TX2 ) ) ) );
		Orders::check( 12, 'test' );
		same( 'on-hold', $order->status, 'held' );
		$w->result( cur( paid( 1, array( 'status' => 'overpaid', 'received' => 150005000, 'txids' => array( W_TX1, W_TX2 ) ) ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'processing', $order->status, 'paid again' );
		same( 1, $order->paid_calls, 'payment_complete still once: the paid date, stock and emails are not done twice' );
	}
);

test(
	'a lock taken over after its time is not released by its old holder; a check holds its lock long enough for its reads',
	static function (): void {
		shop();
		$old = \LatarisPay\WP\Lock::acquire( 'order_77', 60 );
		check( is_string( $old ) && '' !== $old, 'taken, with the holder\'s token' );
		same( null, \LatarisPay\WP\Lock::acquire( 'order_77', 60 ), 'held: refused' );
		// The old holder is slow: its lock runs out and another takes it over.
		$GLOBALS['wpdb']->rows['ltrpay_lock_order_77'] = ( time() - 1 ) . ':' . $old;
		$new = \LatarisPay\WP\Lock::acquire( 'order_77', 60 );
		check( is_string( $new ) && $new !== $old, 'taken over by a new holder' );
		\LatarisPay\WP\Lock::release( 'order_77', $old );
		same( null, \LatarisPay\WP\Lock::acquire( 'order_77', 60 ), 'the old holder\'s release left the new holder\'s lock in place' );
		\LatarisPay\WP\Lock::release( 'order_77', $new );
		check( is_string( \LatarisPay\WP\Lock::acquire( 'order_77', 60 ) ), 'the new holder\'s release frees it' );
		check( Orders::CHECK_LOCK >= ( 3 + 2 * P::MAX_PAYMENTS ) * \LatarisPay\Core\WalletClient::TIMEOUT, 'a check\'s lock outlasts the most wallet calls one check makes' );
	}
);

test(
	'a network switch is never silent: refused while orders are open unless confirmed, and each open order says why it is no longer checked',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$post  = array( 'url' => 'http://127.0.0.1:47534/', 'network' => 'devnet', 'credential_mode' => 'value' );
		same( array( 12 ), Orders::open_ids( 20 ), 'the open orders are listed' );
		same( 'network_open_orders', ConnectionPage::save_result( $post ), 'refused while an order is open' );
		same( 'regtest', Settings::network(), 'not changed' );
		$post['confirm_network'] = '1';
		same( 'saved', ConnectionPage::save_result( $post ), 'saved once confirmed' );
		same( 'devnet', Settings::network(), 'changed' );
		// The order stays open, with one note, and is checked again once the network is set back.
		$before = count( $w->requests );
		Orders::check( 12, 'test' );
		Orders::check( 12, 'test' );
		same( $before, count( $w->requests ), 'the wallet is not asked about another network\'s invoice' );
		same( '1', $order->get_meta( Orders::META_OPEN ), 'still open' );
		same( 1, count( array_filter( $order->notes, static fn( $n ) => false !== strpos( $n, 'network' ) ) ), 'one note says why' );
		$post['network'] = 'regtest';
		ConnectionPage::save_result( $post );
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'processing', $order->status, 'set back: checked and paid' );
	}
);

test(
	'an order edited after its payment request goes on hold with a note instead of being paid at the old amount',
	static function (): void {
		$w            = shop();
		$order        = place( $w, cur() );
		$order->total = '2.00'; // The merchant added an item after checkout.
		$w->result( cur( paid( 1 ) ) );
		$w->result( work( 1, 2 ) );
		Orders::check( 12, 'test' );
		same( 'on-hold', $order->status, 'on hold' );
		same( 0, $order->paid_calls, 'not completed' );
		check( false !== strpos( end( $order->notes ), 'edited' ), 'the note says the order was edited' );
		same( 'review', PaymentBox::view( $order )['stage'], 'the customer is told the shop reviews it' );
	}
);

test(
	'orders are found by their payment request in either order storage: the posts table drops a meta_query, so the plugin adds its own there',
	static function (): void {
		foreach ( array( false, true ) as $posts ) {
			$w     = shop();
			$order = place( $w, cur() );
			WPS::$posts_storage = $posts;
			Orders::register();
			$where = $posts ? 'posts table' : 'order tables';
			// Another LTR order with no payment request (its checkout failed), and one no longer watched.
			$other                   = new WC_Order( 11 );
			$other->method           = Settings::GATEWAY_ID;
			$closed                  = new WC_Order( 14 );
			$closed->method          = Settings::GATEWAY_ID;
			$closed->update_meta_data( Orders::META_OPEN, '0' );
			$closed->update_meta_data( Orders::META_NEXT, '0' );
			$invoice = (int) $order->get_meta( Orders::META_INVOICE );
			$address = (string) $order->get_meta( Orders::META_ADDRESS );
			same( array( 12 ), Orders::find_all( $invoice, $address, 5 ), "$where: only the order of this payment request" );
			same( 12, Orders::find( $invoice, $address ), "$where: found" );
			same( 0, Orders::find( $invoice + 1, $address ), "$where: another request number finds nothing" );
			same( array( 12 ), Orders::open_ids( 20 ), "$where: only the watched order is open" );
			$order->update_meta_data( Orders::META_NEXT, '0' );
			same( array( 12 ), Orders::due( 20 ), "$where: only the watched order is due" );
			Orders::check( 12, 'test' );
			check( false === strpos( (string) end( $order->notes ), 'another order' ), "$where: a lone order is not taken for a copy" );
		}
	}
);

test(
	'two orders tied to one payment request (a copied order) are both held, never both paid',
	static function (): void {
		$w     = shop();
		$order = place( $w, cur() );
		$copy  = clone $order;
		$copy->id = 13;
		WPS::$orders[13] = $copy;
		$before = count( $w->requests );
		Orders::check( 13, 'test' );
		same( 0, $copy->paid_calls, 'the copy is not completed' );
		same( 'on-hold', $copy->status, 'held' );
		check( false !== strpos( end( $copy->notes ), 'another order' ), 'the note names the problem' );
		same( $before, count( $w->requests ), 'the wallet is not asked' );
		same( '0', $copy->get_meta( Orders::META_OPEN ), 'no longer checked: the merchant decides' );
	}
);
