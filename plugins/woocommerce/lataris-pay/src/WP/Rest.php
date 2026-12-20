<?php
/**
 * REST routes:
 *
 * - `POST /lataris-pay/v1/webhook`: events from the wallet service. Open to any caller by design
 *   (the wallet service has no WordPress account); every request is authenticated by its HMAC
 *   signature and timestamp before anything in it is read, replays are refused, and the event only
 *   wakes a fresh read of the invoice from the wallet service: nothing in the body is trusted.
 * - `GET /lataris-pay/v1/order-status`: the customer's payment box asks for the live state. Allowed
 *   only with the order's key (as in the order's own page link), compared in constant time.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\WebhookResult;
use LatarisPay\Core\WebhookVerifier;
use WC_Order;
use WP_REST_Request;
use WP_REST_Response;

defined( 'ABSPATH' ) || exit;

/** REST routes. */
final class Rest {

	/** Namespace. */
	public const NS = 'lataris-pay/v1';

	/** Seconds between wallet reads asked for by one order's status page. */
	private const PAGE_EVERY = 15;

	/** Hook in. */
	public static function register(): void {
		add_action( 'rest_api_init', array( self::class, 'routes' ) );
	}

	/** Register the routes. */
	public static function routes(): void {
		register_rest_route(
			self::NS,
			'/webhook',
			array(
				'methods'             => 'POST',
				'callback'            => array( self::class, 'webhook' ),
				'permission_callback' => '__return_true', // Authenticated by the signature in the handler.
			)
		);
		register_rest_route(
			self::NS,
			'/order-status',
			array(
				'methods'             => 'GET',
				'callback'            => array( self::class, 'status' ),
				'permission_callback' => array( self::class, 'can_see' ),
				'args'                => array(
					'order' => array(
						'required'          => true,
						'sanitize_callback' => 'absint',
					),
					'key'   => array(
						'required'          => true,
						'sanitize_callback' => 'sanitize_text_field',
					),
				),
			)
		);
	}

	/**
	 * Handle a webhook.
	 *
	 * @param WP_REST_Request $request Request.
	 */
	public static function webhook( WP_REST_Request $request ): WP_REST_Response {
		$headers = array();
		foreach ( array( 'lataris-webhook-id', 'lataris-webhook-timestamp', 'lataris-webhook-signature' ) as $name ) {
			$value            = $request->get_header( $name );
			$headers[ $name ] = is_string( $value ) ? $value : '';
		}
		$verifier = new WebhookVerifier( Settings::webhook_secret(), Settings::network(), new TransientReplayStore() );
		$result   = $verifier->verify( $headers, (string) $request->get_body(), time() );
		if ( WebhookResult::REFUSE === $result->outcome ) {
			if ( 'bad_signature' === $result->reason || 'unsigned' === $result->reason ) {
				Log::warning( 'webhook refused: ' . $result->reason );
			}
			return self::answer( $result->status, $result->reason );
		}
		if ( WebhookResult::DONE === $result->outcome ) {
			return self::answer( 200, $result->reason );
		}
		$order_id = Orders::find( $result->invoice_id, $result->address );
		if ( 0 === $order_id ) {
			// Not an order of this shop (another program uses the same wallet, or the order was deleted).
			$verifier->handled( $result->event_id );
			return self::answer( 200, 'no_order' );
		}
		if ( ! Orders::check( $order_id, 'webhook' ) ) {
			// The wallet could not be read, or another check holds the order: the wallet service retries.
			return self::answer( 503, 'retry' );
		}
		$verifier->handled( $result->event_id );
		return self::answer( 200, 'ok' );
	}

	/**
	 * A small JSON answer.
	 *
	 * @param int    $status HTTP status.
	 * @param string $reason Word.
	 */
	private static function answer( int $status, string $reason ): WP_REST_Response {
		$r = new WP_REST_Response( array( 'result' => $reason ), $status );
		$r->header( 'Cache-Control', 'no-store' );
		return $r;
	}

	/**
	 * The order of a status request, when its key matches.
	 *
	 * @param WP_REST_Request $request Request.
	 */
	private static function order_of( WP_REST_Request $request ): ?WC_Order {
		$order = wc_get_order( (int) $request->get_param( 'order' ) );
		$key   = (string) $request->get_param( 'key' );
		if ( ! $order instanceof WC_Order || '' === $key || ! Orders::has_invoice( $order ) ) {
			return null;
		}
		return hash_equals( (string) $order->get_order_key(), $key ) ? $order : null;
	}

	/**
	 * Permission for the status route: the order's key.
	 *
	 * @param WP_REST_Request $request Request.
	 */
	public static function can_see( WP_REST_Request $request ): bool {
		return null !== self::order_of( $request );
	}

	/**
	 * The live state for the customer's payment box. Reads the wallet at most every 15 seconds per order.
	 *
	 * @param WP_REST_Request $request Request.
	 */
	public static function status( WP_REST_Request $request ): WP_REST_Response {
		$order = self::order_of( $request );
		if ( null === $order ) {
			return self::answer( 404, 'not_found' );
		}
		$open    = '1' === $order->get_meta( Orders::META_OPEN );
		$checked = (int) $order->get_meta( Orders::META_CHECKED );
		if ( $open && $checked + self::PAGE_EVERY <= time() ) {
			Orders::check( $order->get_id(), 'page' );
			$order = Orders::fresh( $order->get_id() ) ?? $order;
		}
		$view = PaymentBox::view( $order );
		$r    = new WP_REST_Response(
			array(
				'stage'   => $view['stage'],
				'message' => $view['message'],
			),
			200
		);
		$r->header( 'Cache-Control', 'no-store' );
		return $r;
	}
}
