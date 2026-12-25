<?php
/**
 * Orders paid with LTR: making the order's one payment request, and checking it.
 *
 * Every order keeps (as order meta, through the order object, so HPOS and the posts table both
 * work): the invoice number, address, amount in units, payment link and expiry; the rate and total
 * it was converted from; the plugin's state and the invoice's last standing; the status the plugin
 * last set; when to look again and until when. All status changes go through `check()`, under a
 * per-order lock, after a fresh read of the invoice from the wallet service.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\Amount;
use LatarisPay\Core\AmountException;
use LatarisPay\Core\Evaluator;
use LatarisPay\Core\Invoice;
use LatarisPay\Core\PaymentPolicy as P;
use LatarisPay\Core\PaymentUri;
use LatarisPay\Core\WalletClient;
use LatarisPay\Core\WalletException;
use WC_Order;

defined( 'ABSPATH' ) || exit;

/** Order handling. */
final class Orders {

	public const META_INVOICE    = '_ltrpay_invoice_id';
	public const META_ADDRESS    = '_ltrpay_address';
	public const META_UNITS      = '_ltrpay_amount_units';
	public const META_URI        = '_ltrpay_uri';
	public const META_EXPIRES    = '_ltrpay_expires';
	public const META_NETWORK    = '_ltrpay_network';
	public const META_RATE       = '_ltrpay_rate';
	public const META_TOTAL      = '_ltrpay_shop_total';
	public const META_STATE      = '_ltrpay_state';
	public const META_TARGET     = '_ltrpay_target';
	public const META_SET_STATUS = '_ltrpay_set_status';
	public const META_OPEN       = '_ltrpay_open';
	public const META_NEXT       = '_ltrpay_next_check';
	public const META_UNTIL      = '_ltrpay_watch_until';
	public const META_CHECKED    = '_ltrpay_last_checked';
	public const META_LAST       = '_ltrpay_last_invoice';
	public const META_NEED       = '_ltrpay_confirmations_needed';
	public const META_CONFIRMED_AT = '_ltrpay_confirmed_at';
	public const META_FAILURES   = '_ltrpay_failures';
	public const META_PAID_TXIDS = '_ltrpay_paid_txids';
	public const META_PAID_ONCE  = '_ltrpay_paid_once';
	public const META_NET_NOTED  = '_ltrpay_network_noted';

	/** The order query variable that carries query()'s meta clauses to the posts-table storage. */
	private const QUERY_VAR = 'lataris_pay_meta';

	/** Consecutive answers that the wallet holds another invoice (or none) under the number, before the order is closed. */
	public const MISSING_LIMIT = 6;

	/**
	 * Seconds a check holds its order's lock: longer than the most wallet calls one check makes (the invoice
	 * and up to MAX_PAYMENTS transactions, twice, and getwalletinfo in between, each with its timeout).
	 */
	public const CHECK_LOCK = ( 4 + 2 * P::MAX_PAYMENTS ) * WalletClient::TIMEOUT;

	/** First wait after a failed check; it doubles with each failure, up to an hour. */
	private const FAIL_WAIT = 300;

	/** META_SET_STATUS while payment_complete() runs: whichever paid status it gives. */
	private const PAID_MARK = '*paid*';

	/** Seconds between checks while a payment is awaited or seen. */
	private const ACTIVE_EVERY = 60;

	/** Seconds between checks of a settled, cancelled or held order. */
	private const QUIET_EVERY = 600;

	/** How long a paid order is watched for a reorganisation. */
	private const WATCH_PAID = DAY_IN_SECONDS;

	/** How long a cancelled or held order is watched for a late payment or a change. */
	private const WATCH_OTHER = 7 * DAY_IN_SECONDS;

	/**
	 * Whether the order is paid with this plugin and has an invoice.
	 *
	 * @param WC_Order $order Order.
	 */
	public static function has_invoice( WC_Order $order ): bool {
		return Settings::GATEWAY_ID === $order->get_payment_method() && (int) $order->get_meta( self::META_INVOICE ) > 0;
	}

	/**
	 * Make the order's payment request at checkout. Throws CheckoutError with a sentence for the
	 * customer; on any failure the order keeps no invoice and its status is left as WooCommerce set it.
	 *
	 * @param WC_Order $order Order.
	 * @throws CheckoutError When no payment request can be made.
	 */
	public static function start( WC_Order $order ): void {
		$total = Settings::decimal_string( $order->get_total( 'edit' ) );
		if ( self::has_invoice( $order ) ) {
			self::reuse_or_refuse( $order, $total );
			return;
		}
		try {
			$units = Settings::units_for( $total, $order->get_currency() );
			Amount::check( $units );
		} catch ( AmountException $e ) {
			Log::warning( 'order ' . $order->get_id() . ': the total cannot be converted to LTR: ' . $e->getMessage() );
			throw new CheckoutError( __( 'This order cannot be paid in LTR. Please choose another payment method.', 'lataris-pay' ) );
		}
		if ( $units < Amount::DUST_LIMIT ) {
			throw new CheckoutError( __( 'This order cannot be paid in LTR. Please choose another payment method.', 'lataris-pay' ) );
		}
		$lock  = 'order_' . $order->get_id();
		$token = Lock::acquire( $lock, 60 );
		if ( null === $token ) {
			throw new CheckoutError( __( 'Payment in LTR is not available right now. Please try again later or choose another payment method.', 'lataris-pay' ) );
		}
		// Another request for the same order may have made the payment request between the first
		// look and the lock: look again, at the order as stored now.
		$fresh = self::fresh( $order->get_id() );
		if ( null !== $fresh && self::has_invoice( $fresh ) ) {
			try {
				self::reuse_or_refuse( $fresh, $total );
			} finally {
				Lock::release( $lock, $token );
			}
			return;
		}
		try {
			/* translators: 1: order number, 2: the shop's name. Shown in the customer's wallet as what the payment is for. */
			$label   = PaymentUri::clean_text( sprintf( __( 'Order %1$s at %2$s', 'lataris-pay' ), $order->get_order_number(), wp_specialchars_decode( get_bloginfo( 'name' ), ENT_QUOTES ) ) );
			$invoice = Settings::client()->create_invoice( $units, $label, Settings::expiry() );
		} catch ( WalletException $e ) {
			Lock::release( $lock, $token );
			Log::warning( 'order ' . $order->get_id() . ': no payment request was made: ' . $e->kind . ': ' . $e->getMessage() );
			$order->add_order_note( Notes::no_invoice( $e ) );
			throw new CheckoutError( __( 'Payment in LTR is not available right now. Please try again later or choose another payment method.', 'lataris-pay' ) );
		}
		try {
			$now = time();
			$order->update_meta_data( self::META_INVOICE, (string) $invoice->id );
			$order->update_meta_data( self::META_ADDRESS, $invoice->address );
			$order->update_meta_data( self::META_UNITS, (string) $invoice->amount );
			$order->update_meta_data( self::META_URI, $invoice->uri );
			$order->update_meta_data( self::META_EXPIRES, (string) $invoice->expires );
			$order->update_meta_data( self::META_NETWORK, Settings::network() );
			$order->update_meta_data( self::META_TOTAL, $total . ' ' . $order->get_currency() );
			$order->update_meta_data( self::META_RATE, Settings::currency_is_ltr( $order->get_currency() ) ? '' : Settings::rate() );
			$order->update_meta_data( self::META_STATE, P::AWAITING );
			$order->update_meta_data( self::META_TARGET, P::AWAITING );
			$order->update_meta_data( self::META_NEED, (string) P::confirmations( Settings::network(), Settings::level() ) );
			$order->update_meta_data( self::META_OPEN, '1' );
			$order->update_meta_data( self::META_NEXT, (string) ( $now + self::ACTIVE_EVERY ) );
			$order->update_meta_data( self::META_UNTIL, (string) ( $invoice->expires + self::WATCH_OTHER ) );
			$order->update_meta_data( self::META_CHECKED, (string) $now );
			self::store_snapshot( $order, $invoice );
			$order->update_meta_data( self::META_SET_STATUS, 'on-hold' );
			$order->save();
			$order->update_status( 'on-hold', Notes::invoice_made( $invoice ) );
			$order->update_meta_data( self::META_SET_STATUS, $order->get_status() );
			$order->save();
		} finally {
			Lock::release( $lock, $token );
		}
	}

	/**
	 * One payment request per order, ever: a second one could be paid while the first is forgotten.
	 * A repeated submission of the same order reuses the open one, as long as the order's total is
	 * still the one the payment request was made for; otherwise the customer is told.
	 *
	 * @param WC_Order $order Order that has an invoice.
	 * @param string   $total The order's total now.
	 * @throws CheckoutError When the open request cannot be reused.
	 */
	private static function reuse_or_refuse( WC_Order $order, string $total ): void {
		$same_total = $order->get_meta( self::META_TOTAL ) === $total . ' ' . $order->get_currency();
		if ( $same_total && P::AWAITING === $order->get_meta( self::META_STATE ) && (int) $order->get_meta( self::META_EXPIRES ) > time() + 60 ) {
			if ( $order->has_status( array( 'pending', 'failed' ) ) ) {
				$order->update_meta_data( self::META_SET_STATUS, 'on-hold' );
				$order->update_status( 'on-hold' );
				$order->update_meta_data( self::META_SET_STATUS, $order->get_status() );
				$order->save();
			}
			return;
		}
		throw new CheckoutError( __( 'This order already has a payment request. Please open your order page to see it.', 'lataris-pay' ) );
	}

	/**
	 * The order as stored now, not as a copy loaded earlier in this request (WordPress and
	 * WooCommerce keep loaded orders in caches).
	 *
	 * @param int $order_id Order id.
	 */
	public static function fresh( int $order_id ): ?WC_Order {
		if ( function_exists( 'clean_post_cache' ) ) {
			clean_post_cache( $order_id );
		}
		if ( function_exists( 'wc_get_container' ) && class_exists( '\Automattic\WooCommerce\Caches\OrderCache' ) ) {
			try {
				wc_get_container()->get( '\Automattic\WooCommerce\Caches\OrderCache' )->remove( $order_id );
			} catch ( \Throwable $e ) {
				unset( $e ); // Without the cache helper the order is read as WooCommerce has it.
			}
		}
		$order = wc_get_order( $order_id );
		return $order instanceof WC_Order ? $order : null;
	}

	/**
	 * Check an order's invoice and act on it. Returns false when the check could not be made (the
	 * wallet service could not be read, or another check holds the order): nothing changed then.
	 *
	 * @param int    $order_id Order id.
	 * @param string $source   What asked (webhook, schedule, page, admin), for the log.
	 */
	public static function check( int $order_id, string $source ): bool {
		$lock  = 'order_' . $order_id;
		$token = Lock::acquire( $lock, self::CHECK_LOCK );
		if ( null === $token ) {
			return false;
		}
		try {
			$order = self::fresh( $order_id );
			if ( null === $order || ! self::has_invoice( $order ) ) {
				return true;
			}
			$now = time();
			if ( $order->get_meta( self::META_NETWORK ) !== Settings::network() ) {
				// The shop was switched to another network (the administrator confirmed it with this
				// order open): its invoice is not in this wallet. Say so once, keep the order open, and
				// check it again if the network is set back, until its watch window passes.
				if ( '1' !== $order->get_meta( self::META_NET_NOTED ) ) {
					$order->add_order_note( Notes::other_network( (string) $order->get_meta( self::META_NETWORK ), Settings::network() ) );
					$order->update_meta_data( self::META_NET_NOTED, '1' );
				}
				$order->update_meta_data( self::META_NEXT, (string) ( $now + self::QUIET_EVERY ) );
				if ( (int) $order->get_meta( self::META_UNTIL ) < $now ) {
					$order->update_meta_data( self::META_OPEN, '0' );
					$order->add_order_note( Notes::closed_unchecked() );
				}
				$order->save();
				return true;
			}
			$order->delete_meta_data( self::META_NET_NOTED );
			if ( count( self::find_all( (int) $order->get_meta( self::META_INVOICE ), (string) $order->get_meta( self::META_ADDRESS ), 2 ) ) > 1 ) {
				// Another order holds the same payment request (copied with its meta): one payment must
				// never pay two orders. Held for the merchant, and no longer checked.
				self::apply_hold( $order, Notes::duplicate(), $now );
				return true;
			}
			try {
				$r = Evaluator::check(
					Settings::client(),
					(int) $order->get_meta( self::META_INVOICE ),
					(string) $order->get_meta( self::META_ADDRESS ),
					(int) $order->get_meta( self::META_UNITS ),
					(string) $order->get_meta( self::META_STATE ),
					(string) $order->get_meta( self::META_TARGET ),
					Settings::network(),
					Settings::level(),
					$now,
					(int) $order->get_meta( self::META_CONFIRMED_AT ),
					self::txids( (string) $order->get_meta( self::META_PAID_TXIDS ) ),
					self::last_txids( $order )
				);
			} catch ( WalletException $e ) {
				self::failed( $order, $e, $source, $now );
				return false;
			}
			$order->update_meta_data( self::META_FAILURES, '0' );
			if ( $r['first_confirmed'] > 0 ) {
				$order->update_meta_data( self::META_CONFIRMED_AT, (string) $r['first_confirmed'] );
			}
			if ( P::PAID === $r['decision']['state'] && array() !== $r['paying'] ) {
				$order->update_meta_data( self::META_PAID_TXIDS, implode( ',', $r['paying'] ) );
			}
			if ( 'complete' === $r['decision']['action'] && $order->get_meta( self::META_TOTAL ) !== Settings::decimal_string( $order->get_total( 'edit' ) ) . ' ' . $order->get_currency() ) {
				// The order was edited after its payment request was made: not paid at the old amount.
				$r['decision'] = array(
					'action' => 'hold',
					'state'  => P::LATE,
					'note'   => 'edited',
				);
			}
			self::apply( $order, $r['invoice'], $r['target'], $r['need'], $r['decision'], $now );
			return true;
		} finally {
			Lock::release( $lock, $token );
		}
	}

	/**
	 * A check that could not be made: wait longer each time, and close the order, with a note, once
	 * its watch window has passed or once the wallet has answered MISSING_LIMIT times running that
	 * it holds another invoice (or none) under the order's number, as after a wallet restore. A wallet
	 * that is behind (WalletException::BEHIND: it scans the chain, or its node is away) has just shown
	 * the order's invoice: that starts both counts again.
	 *
	 * @param WC_Order        $order  Order.
	 * @param WalletException $e      Why.
	 * @param string          $source What asked.
	 * @param int             $now    Clock.
	 */
	private static function failed( WC_Order $order, WalletException $e, string $source, int $now ): void {
		$fails = WalletException::BEHIND === $e->kind ? 1 : (int) $order->get_meta( self::META_FAILURES ) + 1;
		Log::warning( 'order ' . $order->get_id() . ' (' . $source . '): the invoice could not be checked (' . $fails . ' in a row): ' . $e->kind . ': ' . $e->getMessage() );
		$order->update_meta_data( self::META_FAILURES, (string) $fails );
		$order->update_meta_data( self::META_NEXT, (string) ( $now + min( HOUR_IN_SECONDS, self::FAIL_WAIT * ( 2 ** min( $fails - 1, 4 ) ) ) ) );
		$missing = in_array( $e->kind, array( WalletException::RESPONSE, WalletException::RPC ), true );
		if ( (int) $order->get_meta( self::META_UNTIL ) < $now ) {
			$order->update_meta_data( self::META_OPEN, '0' );
			$order->add_order_note( Notes::closed_unchecked() );
		} elseif ( $missing && $fails >= self::MISSING_LIMIT ) {
			$order->update_meta_data( self::META_OPEN, '0' );
			$order->add_order_note( Notes::closed_missing() );
		}
		$order->save();
	}

	/**
	 * Hold the order for the merchant and stop checking it.
	 *
	 * @param WC_Order $order Order.
	 * @param string   $note  Why.
	 * @param int      $now   Clock.
	 */
	private static function apply_hold( WC_Order $order, string $note, int $now ): void {
		$ours = self::is_ours( $order );
		$order->update_meta_data( self::META_STATE, P::LATE );
		$order->update_meta_data( self::META_TARGET, P::LATE );
		$order->update_meta_data( self::META_CHECKED, (string) $now );
		$order->update_meta_data( self::META_OPEN, '0' );
		if ( ! $ours ) {
			$order->add_order_note( $note . ' ' . Notes::status_kept() );
		} elseif ( 'on-hold' === $order->get_status() ) {
			$order->add_order_note( $note );
		} else {
			$order->update_meta_data( self::META_SET_STATUS, 'on-hold' );
			$order->update_status( 'on-hold', $note );
		}
		if ( $ours ) {
			$order->update_meta_data( self::META_SET_STATUS, $order->get_status() );
		}
		$order->save();
	}

	/**
	 * Apply a decision to the order.
	 *
	 * @param WC_Order                                         $order    Order.
	 * @param Invoice                                          $invoice  The invoice now.
	 * @param string                                           $target   Its standing.
	 * @param int                                              $need     Confirmations required.
	 * @param array{action:string,state:string,note:string}    $decision Decision.
	 * @param int                                              $now      Clock.
	 */
	private static function apply( WC_Order $order, Invoice $invoice, string $target, int $need, array $decision, int $now ): void {
		$action  = $decision['action'];
		$state   = $decision['state'];
		$changed = $state !== $order->get_meta( self::META_STATE );
		$note    = '' === $decision['note'] ? '' : Notes::decision( $decision['note'], $invoice, $need );
		$ours    = self::is_ours( $order );

		// Everything the plugin knows is written before the order's status changes, so that the
		// status change saves it too: the emails WooCommerce sends on that change see the new
		// state, and a request that dies after the change leaves an order the next check reads
		// correctly.
		$order->update_meta_data( self::META_TARGET, $target );
		$order->update_meta_data( self::META_NEED, (string) $need );
		$order->update_meta_data( self::META_CHECKED, (string) $now );
		$order->update_meta_data( self::META_STATE, $state );
		self::store_snapshot( $order, $invoice );
		if ( $changed ) {
			$until = P::PAID === $state ? $now + self::WATCH_PAID : $now + self::WATCH_OTHER;
			if ( P::AWAITING === $state || P::SEEN === $state || P::UNDERPAID === $state ) {
				$until = max( $now, $invoice->expires ) + self::WATCH_OTHER;
			}
			$order->update_meta_data( self::META_UNTIL, (string) $until );
		}
		$active = in_array( $state, array( P::AWAITING, P::SEEN, P::UNDERPAID ), true );
		$order->update_meta_data( self::META_NEXT, (string) ( $now + ( $active ? self::ACTIVE_EVERY : self::QUIET_EVERY ) ) );
		if ( (int) $order->get_meta( self::META_UNTIL ) < $now ) {
			$order->update_meta_data( self::META_OPEN, '0' );
		}

		if ( in_array( $action, array( 'complete', 'hold', 'cancel' ), true ) && ! $ours ) {
			$order->add_order_note( $note . ' ' . Notes::status_kept() );
		} elseif ( 'complete' === $action ) {
			$order->add_order_note( $note );
			if ( 'overpaid' === $invoice->status && '1' !== $order->get_meta( self::META_PAID_ONCE ) ) {
				$order->add_order_note( Notes::overpaid( $invoice ) );
			}
			$txid = explode( ',', (string) $order->get_meta( self::META_PAID_TXIDS ) )[0];
			$txid = '' !== $txid ? $txid : ( $invoice->txids[0] ?? '' );
			// payment_complete() picks Processing or Completed itself: until it has, the status the
			// plugin set is "whichever paid status WooCommerce gives".
			$order->update_meta_data( self::META_SET_STATUS, self::PAID_MARK );
			if ( '1' === $order->get_meta( self::META_PAID_ONCE ) ) {
				// Paid before, held after a reorganisation, paid again: back to the paid status
				// without a second payment_complete() (no second paid date, stock change or email).
				$order->save();
				$order->update_status( $order->needs_processing() ? 'processing' : 'completed' );
			} else {
				$order->set_transaction_id( $txid );
				$order->update_meta_data( self::META_PAID_ONCE, '1' );
				$order->save();
				$order->payment_complete( $txid );
			}
		} elseif ( 'hold' === $action ) {
			$order->update_meta_data( self::META_SET_STATUS, 'on-hold' );
			if ( 'on-hold' === $order->get_status() ) {
				$order->add_order_note( $note );
			} else {
				$order->update_status( 'on-hold', $note );
			}
		} elseif ( 'cancel' === $action ) {
			$order->update_meta_data( self::META_SET_STATUS, 'cancelled' );
			$order->update_status( 'cancelled', $note );
		} elseif ( 'note' === $action ) {
			$order->add_order_note( $note );
		}

		if ( $ours ) {
			$order->update_meta_data( self::META_SET_STATUS, $order->get_status() );
		}
		$order->save();
	}

	/**
	 * A list of transaction ids kept in meta.
	 *
	 * @param string $text Comma-separated ids.
	 * @return string[]
	 */
	private static function txids( string $text ): array {
		return array_values( array_filter( explode( ',', $text ), static fn( string $t ): bool => 1 === preg_match( '/\A[0-9a-f]{64}\z/', $t ) ) );
	}

	/**
	 * The invoice's payments at the last check.
	 *
	 * @param WC_Order $order Order.
	 * @return string[]
	 */
	private static function last_txids( WC_Order $order ): array {
		$last = json_decode( (string) $order->get_meta( self::META_LAST ), true );
		return is_array( $last ) && is_array( $last['txids'] ?? null ) ? self::txids( implode( ',', array_filter( $last['txids'], 'is_string' ) ) ) : array();
	}

	/**
	 * Whether the order still has the status the plugin last set: the plugin moves an order only
	 * then, never one whose status was changed by hand.
	 *
	 * @param WC_Order $order Order.
	 */
	private static function is_ours( WC_Order $order ): bool {
		$set = (string) $order->get_meta( self::META_SET_STATUS );
		if ( self::PAID_MARK === $set ) {
			return $order->has_status( array( 'processing', 'completed' ) );
		}
		return $order->get_status() === $set;
	}

	/**
	 * Keep what the wallet service last said, for the order page and the admin box.
	 *
	 * @param WC_Order $order   Order.
	 * @param Invoice  $invoice Invoice.
	 */
	private static function store_snapshot( WC_Order $order, Invoice $invoice ): void {
		$order->update_meta_data(
			self::META_LAST,
			wp_json_encode(
				array(
					'status'        => $invoice->status,
					'late'          => $invoice->late,
					'confirmations' => $invoice->confirmations,
					'received'      => $invoice->received,
					'unconfirmed'   => $invoice->unconfirmed,
					'txids'         => array_slice( $invoice->txids, 0, 50 ),
				)
			)
		);
	}

	/**
	 * What the wallet service last said about the order's invoice.
	 *
	 * @param WC_Order $order Order.
	 * @return array{status:string,late:bool,confirmations:int,received:int,unconfirmed:int,txids:string[]}
	 */
	public static function snapshot( WC_Order $order ): array {
		$v = json_decode( (string) $order->get_meta( self::META_LAST ), true );
		$v = is_array( $v ) ? $v : array();
		return array(
			'status'        => is_string( $v['status'] ?? null ) ? $v['status'] : 'unpaid',
			'late'          => true === ( $v['late'] ?? false ),
			'confirmations' => is_int( $v['confirmations'] ?? null ) ? $v['confirmations'] : 0,
			'received'      => is_int( $v['received'] ?? null ) ? $v['received'] : 0,
			'unconfirmed'   => is_int( $v['unconfirmed'] ?? null ) ? $v['unconfirmed'] : 0,
			'txids'         => is_array( $v['txids'] ?? null ) ? array_values( array_filter( $v['txids'], 'is_string' ) ) : array(),
		);
	}

	/**
	 * Find the order of an invoice: the number and the address must both match (numbers start again
	 * after a wallet restore).
	 *
	 * @param int    $invoice_id Invoice number.
	 * @param string $address    Address.
	 */
	public static function find( int $invoice_id, string $address ): int {
		$ids = self::find_all( $invoice_id, $address, 1 );
		return $ids[0] ?? 0;
	}

	/**
	 * The orders that recorded this invoice (more than one only if an order was copied with its meta).
	 *
	 * @param int    $invoice_id Invoice number.
	 * @param string $address    Invoice address.
	 * @param int    $limit      Most orders.
	 * @return int[]
	 */
	public static function find_all( int $invoice_id, string $address, int $limit ): array {
		return self::query(
			array(
				array(
					'key'   => self::META_INVOICE,
					'value' => (string) $invoice_id,
				),
				array(
					'key'   => self::META_ADDRESS,
					'value' => $address,
				),
			),
			$limit,
			array(),
			static function ( WC_Order $order ) use ( $invoice_id, $address ): bool {
				return (string) $invoice_id === (string) $order->get_meta( self::META_INVOICE ) && $address === (string) $order->get_meta( self::META_ADDRESS );
			}
		);
	}

	/**
	 * The orders this plugin still watches (any network).
	 *
	 * @param int $limit Most orders.
	 * @return int[]
	 */
	public static function open_ids( int $limit ): array {
		return self::query(
			array(
				array(
					'key'   => self::META_OPEN,
					'value' => '1',
				),
			),
			$limit,
			array(),
			static function ( WC_Order $order ): bool {
				return '1' === (string) $order->get_meta( self::META_OPEN );
			}
		);
	}

	/**
	 * The open orders whose next check is due, longest waiting first.
	 *
	 * @param int $limit Most orders.
	 * @return int[]
	 */
	public static function due( int $limit ): array {
		$now = time();
		return self::query(
			array(
				array(
					'key'   => self::META_OPEN,
					'value' => '1',
				),
				'next_check' => array(
					'key'     => self::META_NEXT,
					'value'   => (string) $now,
					'compare' => '<=',
					'type'    => 'NUMERIC',
				),
			),
			$limit,
			// The longest waiting first, so every due order is reached in turn.
			array( 'orderby' => array( 'next_check' => 'ASC' ) ),
			static function ( WC_Order $order ) use ( $now ): bool {
				$next = (string) $order->get_meta( self::META_NEXT );
				return '1' === (string) $order->get_meta( self::META_OPEN ) && '' !== $next && (int) $next <= $now;
			}
		);
	}

	/**
	 * The posts-table storage's part of query(): WooCommerce drops a caller's `meta_query` there
	 * and asks only what this filter puts into the WP_Query arguments.
	 */
	public static function register(): void {
		add_filter( 'woocommerce_order_data_store_cpt_get_orders_query', array( self::class, 'posts_query' ), 10, 2 );
	}

	/**
	 * Adds query()'s meta clauses to the posts-table storage's WP_Query arguments.
	 *
	 * @param mixed $args WP_Query arguments.
	 * @param mixed $vars The order query's variables.
	 * @return mixed
	 */
	public static function posts_query( $args, $vars ) {
		if ( ! is_array( $args ) || ! is_array( $vars ) || ! is_array( $vars[ self::QUERY_VAR ] ?? null ) ) {
			return $args;
		}
		$have = is_array( $args['meta_query'] ?? null ) ? $args['meta_query'] : array();
		foreach ( $vars[ self::QUERY_VAR ] as $name => $clause ) {
			if ( is_string( $name ) ) {
				$have[ $name ] = $clause;
			} elseif ( ! in_array( $clause, $have, true ) ) {
				$have[] = $clause;
			}
		}
		$args['meta_query'] = $have; // phpcs:ignore WordPress.DB.SlowDBQuery.slow_db_query_meta_query -- the clauses of query().
		unset( $args[ self::QUERY_VAR ] );
		return $args;
	}

	/**
	 * LTR orders by their meta, in either order storage. The clauses go in twice: as `meta_query`,
	 * which WooCommerce's order tables (HPOS) take, and under this plugin's own query variable, from
	 * which posts_query() gives them to the posts table. Every order found is then read and kept only
	 * if its meta really matches, so a storage that ignored the clauses can never tie a payment
	 * request to another order.
	 *
	 * @param array<int|string,array<string,string>> $meta  Meta clauses.
	 * @param int                                    $limit Most orders.
	 * @param array<string,mixed>                    $more  More query variables.
	 * @param callable                               $is    Whether an order read matches: fn( WC_Order ): bool.
	 * @return int[]
	 */
	private static function query( array $meta, int $limit, array $more, callable $is ): array {
		$ids = wc_get_orders(
			array(
				'limit'          => $limit,
				'return'         => 'ids',
				'payment_method' => Settings::GATEWAY_ID,
				'status'         => array_keys( wc_get_order_statuses() ),
				'meta_query'     => $meta, // phpcs:ignore WordPress.DB.SlowDBQuery.slow_db_query_meta_query -- one lookup per webhook, per minute, or per network change.
				self::QUERY_VAR  => $meta,
			) + $more
		);
		$out = array();
		foreach ( is_array( $ids ) ? $ids : array() as $id ) {
			$order = wc_get_order( $id );
			if ( $order instanceof WC_Order && $is( $order ) ) {
				$out[] = (int) $id;
			}
		}
		return $out;
	}
}
