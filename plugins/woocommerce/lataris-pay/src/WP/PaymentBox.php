<?php
/**
 * What the customer sees: on the order-received page and the order's page, the address, the exact
 * amount, a QR code of the payment link (drawn here, no outside service), the time left and the
 * live state; in emails, the same details as text.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\Amount;
use LatarisPay\Core\PaymentPolicy as P;
use LatarisPay\Core\PaymentUri;
use LatarisPay\Core\QrCode;
use WC_Order;

defined( 'ABSPATH' ) || exit;

/** Customer-facing payment box. */
final class PaymentBox {

	/** Hook in. */
	public static function register(): void {
		add_action( 'woocommerce_thankyou_' . Settings::GATEWAY_ID, array( self::class, 'thankyou' ), 5 );
		add_action( 'woocommerce_view_order', array( self::class, 'view_order' ), 5 );
		add_action( 'woocommerce_email_before_order_table', array( self::class, 'email' ), 10, 4 );
		add_action( 'wp_enqueue_scripts', array( self::class, 'assets' ) );
	}

	/** Register the box's script and style (enqueued only where a box is shown). */
	public static function assets(): void {
		wp_register_style( 'lataris-pay', plugins_url( 'assets/css/pay.css', LATARIS_PAY_FILE ), array(), LATARIS_PAY_VERSION );
		wp_register_script( 'lataris-pay-status', plugins_url( 'assets/js/status.js', LATARIS_PAY_FILE ), array(), LATARIS_PAY_VERSION, true );
	}

	/**
	 * Where the order stands, for the customer.
	 *
	 * @param WC_Order $order Order.
	 * @return array{stage:string,message:string,details:bool,units:int}
	 */
	public static function view( WC_Order $order ): array {
		$state   = (string) $order->get_meta( Orders::META_STATE );
		$snap    = Orders::snapshot( $order );
		$amount  = (int) $order->get_meta( Orders::META_UNITS );
		$expired = (int) $order->get_meta( Orders::META_EXPIRES ) <= time();
		$need    = max( 1, (int) $order->get_meta( Orders::META_NEED ) );
		switch ( $state ) {
			case P::PAID:
				return self::stage( 'paid', __( 'Your payment is confirmed. Thank you.', 'lataris-pay' ) );
			case P::EXPIRED:
				return self::stage( 'expired', __( 'The time to pay has run out, so the order was cancelled. If you sent a payment, please contact the shop.', 'lataris-pay' ) );
			case P::LATE:
			case P::REVERSED:
				return self::stage( 'review', __( 'The shop is reviewing this payment and will contact you.', 'lataris-pay' ) );
			case P::UNDERPAID:
				if ( $expired ) {
					return self::stage( 'review', __( 'Only part of the amount arrived before the time to pay ran out. The shop will contact you.', 'lataris-pay' ) );
				}
				$left = max( 0, $amount - $snap['received'] );
				return array(
					'stage'   => 'underpaid',
					'message' => sprintf(
						/* translators: 1: amount received in LTR, 2: amount of the order in LTR, 3: amount still to send in LTR. */
						__( 'Part of the payment has arrived: %1$s LTR of %2$s LTR. Please send the remaining %3$s LTR to the same address.', 'lataris-pay' ),
						Amount::format( min( $snap['received'], Amount::MAX_MONEY ) ),
						Amount::format( $amount ),
						Amount::format( $left )
					),
					'details' => $left >= 1,
					'units'   => $left,
				);
			case P::SEEN:
				if ( in_array( $snap['status'], array( 'paid', 'overpaid' ), true ) ) {
					return self::stage(
						'confirming',
						sprintf(
							/* translators: 1: confirmations so far, 2: confirmations needed. */
							__( 'Your payment is in a block and is being confirmed: %1$d of %2$d confirmations.', 'lataris-pay' ),
							min( $snap['confirmations'], $need ),
							$need
						)
					);
				}
				return self::stage( 'seen', __( 'Your payment has been seen. The order is confirmed once the payment is in a block and has enough confirmations.', 'lataris-pay' ) );
			default:
				if ( $expired ) {
					return self::stage( 'seen', __( 'The time to pay has run out. The order is being checked one last time.', 'lataris-pay' ) );
				}
				return array(
					'stage'   => 'awaiting',
					'message' => __( 'Waiting for your payment. Send exactly the amount below to the address below before the time shown.', 'lataris-pay' ),
					'details' => true,
					'units'   => $amount,
				);
		}
	}

	/**
	 * A stage without payment details.
	 *
	 * @param string $stage   Stage.
	 * @param string $message Message.
	 * @return array{stage:string,message:string,details:bool,units:int}
	 */
	private static function stage( string $stage, string $message ): array {
		return array(
			'stage'   => $stage,
			'message' => $message,
			'details' => false,
			'units'   => 0,
		);
	}

	/**
	 * On the order-received page.
	 *
	 * @param int $order_id Order id.
	 */
	public static function thankyou( $order_id ): void {
		$order = wc_get_order( $order_id );
		if ( $order instanceof WC_Order ) {
			self::render( $order );
		}
	}

	/**
	 * On the customer's order page.
	 *
	 * @param int $order_id Order id.
	 */
	public static function view_order( $order_id ): void {
		$order = wc_get_order( $order_id );
		if ( $order instanceof WC_Order && Orders::has_invoice( $order ) ) {
			self::render( $order );
		}
	}

	/**
	 * The box.
	 *
	 * @param WC_Order $order Order.
	 */
	public static function render( WC_Order $order ): void {
		if ( ! Orders::has_invoice( $order ) ) {
			return;
		}
		wp_enqueue_style( 'lataris-pay' );
		$view    = self::view( $order );
		$address = (string) $order->get_meta( Orders::META_ADDRESS );
		$network = (string) $order->get_meta( Orders::META_NETWORK );
		$expires = (int) $order->get_meta( Orders::META_EXPIRES );
		$status  = add_query_arg(
			array(
				'order' => $order->get_id(),
				'key'   => $order->get_order_key(),
			),
			rest_url( Rest::NS . '/order-status' )
		);
		$live = in_array( $view['stage'], array( 'awaiting', 'seen', 'confirming', 'underpaid' ), true );
		if ( $live ) {
			wp_enqueue_script( 'lataris-pay-status' );
		}

		echo '<section class="ltrpay-box" data-ltrpay-status="' . esc_url( $status ) . '" data-ltrpay-stage="' . esc_attr( $view['stage'] ) . '"' . ( $live ? ' data-ltrpay-live="1"' : '' ) . '>';
		echo '<h2>' . esc_html__( 'Payment in LTR', 'lataris-pay' ) . '</h2>';
		echo '<p class="ltrpay-message" role="status" aria-live="polite">' . esc_html( $view['message'] ) . '</p>';
		if ( $view['details'] ) {
			$uri = PaymentUri::format( $address, $network, $view['units'] );
			$svg = QrCode::svg( $uri, __( 'QR code of the payment request', 'lataris-pay' ) );
			echo '<div class="ltrpay-details">';
			if ( null !== $svg ) {
				// The SVG is drawn by QrCode from the payment link; its only text, the label, is escaped there.
				echo '<div class="ltrpay-qr">' . $svg . '</div>'; // phpcs:ignore WordPress.Security.EscapeOutput.OutputNotEscaped
			}
			echo '<dl class="ltrpay-fields">';
			echo '<dt>' . esc_html__( 'Amount', 'lataris-pay' ) . '</dt><dd><code class="ltrpay-copy">' . esc_html( Amount::format( $view['units'] ) ) . '</code> LTR</dd>';
			echo '<dt>' . esc_html__( 'Address', 'lataris-pay' ) . '</dt><dd><code class="ltrpay-copy ltrpay-address">' . esc_html( $address ) . '</code></dd>';
			echo '<dt>' . esc_html__( 'Pay before', 'lataris-pay' ) . '</dt><dd><time datetime="' . esc_attr( gmdate( 'c', $expires ) ) . '">' . esc_html( wp_date( get_option( 'date_format' ) . ' ' . get_option( 'time_format' ), $expires ) ) . '</time></dd>';
			echo '</dl>';
			echo '<p><a class="button ltrpay-open" href="' . esc_url( $uri, array( 'lataris' ) ) . '">' . esc_html__( 'Open in your wallet', 'lataris-pay' ) . '</a></p>';
			echo '</div>';
			echo '<p class="ltrpay-note">' . esc_html__( 'Send the exact amount in one payment if you can. This page updates by itself.', 'lataris-pay' ) . '</p>';
		}
		echo '</section>';
	}

	/**
	 * In the customer's "order on hold" email, sent when the payment request is made: the details
	 * as text. No other email carries them, so a customer whose order is paid is never asked to pay.
	 *
	 * @param WC_Order    $order         Order.
	 * @param bool        $sent_to_admin Whether the email goes to the shop.
	 * @param bool        $plain_text    Whether the email is plain text.
	 * @param object|null $email         The WooCommerce email being sent.
	 */
	public static function email( $order, $sent_to_admin = false, $plain_text = false, $email = null ): void {
		if ( $sent_to_admin || ! $order instanceof WC_Order || ! Orders::has_invoice( $order ) ) {
			return;
		}
		if ( ! is_object( $email ) || ! isset( $email->id ) || 'customer_on_hold_order' !== $email->id ) {
			return;
		}
		$view = self::view( $order );
		if ( ! $view['details'] ) {
			return;
		}
		$amount  = Amount::format( $view['units'] );
		$address = (string) $order->get_meta( Orders::META_ADDRESS );
		$when    = wp_date( get_option( 'date_format' ) . ' ' . get_option( 'time_format' ), (int) $order->get_meta( Orders::META_EXPIRES ) );
		/* translators: 1: amount in LTR, 2: address, 3: date and time. */
		$text = sprintf( __( 'To pay, send exactly %1$s LTR to %2$s before %3$s. Your order page shows the payment as it arrives.', 'lataris-pay' ), $amount, $address, $when );
		if ( $plain_text ) {
			echo esc_html( $text ) . "\n\n";
		} else {
			echo '<p>' . esc_html( $text ) . '</p>';
		}
	}
}
