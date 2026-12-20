<?php
/**
 * A box on the order's admin screen (posts table and HPOS): the payment request, what the wallet
 * service last reported, the rule the order is held to, a "Check now" button, and the refund notice.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use Automattic\WooCommerce\Internal\DataStores\Orders\CustomOrdersTableController;
use LatarisPay\Core\Amount;
use WC_Order;

defined( 'ABSPATH' ) || exit;

/** Order admin box. */
final class AdminBox {

	/** Hook in. */
	public static function register(): void {
		add_action( 'add_meta_boxes', array( self::class, 'add' ) );
		add_action( 'admin_post_lataris_pay_check_order', array( self::class, 'check_now' ) );
	}

	/** Add the box to the order screen. */
	public static function add(): void {
		$screen = 'shop_order';
		if ( function_exists( 'wc_get_container' ) && class_exists( CustomOrdersTableController::class )
			&& wc_get_container()->get( CustomOrdersTableController::class )->custom_orders_table_usage_is_enabled() ) {
			$screen = wc_get_page_screen_id( 'shop-order' );
		}
		add_meta_box( 'lataris-pay', __( 'Payment in LTR', 'lataris-pay' ), array( self::class, 'render' ), $screen, 'side', 'high' );
	}

	/**
	 * The box.
	 *
	 * @param \WP_Post|WC_Order $object The order or its post.
	 */
	public static function render( $object ): void {
		$order = $object instanceof WC_Order ? $object : wc_get_order( $object->ID );
		if ( ! $order instanceof WC_Order || Settings::GATEWAY_ID !== $order->get_payment_method() ) {
			echo '<p>' . esc_html__( 'This order is not paid in LTR.', 'lataris-pay' ) . '</p>';
			return;
		}
		if ( ! Orders::has_invoice( $order ) ) {
			echo '<p>' . esc_html__( 'No payment request was made for this order. The order notes say why.', 'lataris-pay' ) . '</p>';
			return;
		}
		$snap = Orders::snapshot( $order );
		$rows = array(
			__( 'Invoice', 'lataris-pay' )             => (string) $order->get_meta( Orders::META_INVOICE ),
			__( 'Amount', 'lataris-pay' )              => Amount::format( (int) $order->get_meta( Orders::META_UNITS ) ) . ' LTR',
			__( 'Address', 'lataris-pay' )             => (string) $order->get_meta( Orders::META_ADDRESS ),
			__( 'Order total', 'lataris-pay' )         => (string) $order->get_meta( Orders::META_TOTAL ),
			__( 'Rate used', 'lataris-pay' )           => (string) $order->get_meta( Orders::META_RATE ),
			__( 'Wallet status', 'lataris-pay' )       => $snap['status'] . ( $snap['late'] ? ' ' . __( '(late)', 'lataris-pay' ) : '' ),
			__( 'Received', 'lataris-pay' )            => Notes::ltr( $snap['received'] ) . ' LTR',
			__( 'Not yet in a block', 'lataris-pay' )  => Notes::ltr( $snap['unconfirmed'] ) . ' LTR',
			__( 'Confirmations', 'lataris-pay' )       => $snap['confirmations'] . ' / ' . (int) $order->get_meta( Orders::META_NEED ),
			__( 'Last checked', 'lataris-pay' )        => wp_date( get_option( 'date_format' ) . ' ' . get_option( 'time_format' ), (int) $order->get_meta( Orders::META_CHECKED ) ),
		);
		echo '<dl class="ltrpay-admin">';
		foreach ( $rows as $label => $value ) {
			if ( '' === $value ) {
				continue;
			}
			echo '<dt><strong>' . esc_html( $label ) . '</strong></dt><dd style="margin:0 0 6px;word-break:break-all">' . esc_html( $value ) . '</dd>';
		}
		echo '</dl>';
		if ( current_user_can( 'edit_shop_orders' ) ) {
			$url = wp_nonce_url( add_query_arg( array( 'action' => 'lataris_pay_check_order', 'order' => $order->get_id() ), admin_url( 'admin-post.php' ) ), 'lataris_pay_check_order_' . $order->get_id() );
			echo '<p><a class="button" href="' . esc_url( $url ) . '">' . esc_html__( 'Check now', 'lataris-pay' ) . '</a></p>';
		}
		echo '<p class="description">' . esc_html__( 'Refunds are made by hand: send the coins from your wallet, then record the refund here. This plugin never sends coins.', 'lataris-pay' ) . '</p>';
	}

	/** "Check now". */
	public static function check_now(): void {
		$order_id = isset( $_GET['order'] ) ? absint( $_GET['order'] ) : 0; // phpcs:ignore WordPress.Security.NonceVerification.Recommended -- verified next.
		if ( ! current_user_can( 'edit_shop_orders' ) ) {
			wp_die( esc_html__( 'You are not allowed to check this order.', 'lataris-pay' ), '', array( 'response' => 403 ) );
		}
		check_admin_referer( 'lataris_pay_check_order_' . $order_id );
		$order = wc_get_order( $order_id );
		if ( $order instanceof WC_Order ) {
			if ( ! Orders::check( $order_id, 'admin' ) ) {
				$order->add_order_note( __( 'The payment request could not be checked just now: the wallet service could not be read. The details are in the WooCommerce log (source lataris-pay).', 'lataris-pay' ) );
			}
			wp_safe_redirect( $order->get_edit_order_url() );
			exit;
		}
		wp_safe_redirect( admin_url() );
		exit;
	}
}
