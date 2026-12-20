<?php
/**
 * The payment method in the block checkout. The block checkout places the order through the
 * gateway's own `process_payment`, so the flow is the same as in the classic checkout; this class
 * only gives the block its label and description. The script is plain JavaScript using the globals
 * WooCommerce provides (no build step).
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use Automattic\WooCommerce\Blocks\Payments\Integrations\AbstractPaymentMethodType;

defined( 'ABSPATH' ) || exit;

/** Block checkout integration. */
final class BlocksSupport extends AbstractPaymentMethodType {

	/**
	 * The payment method's name (the gateway id).
	 *
	 * @var string
	 */
	protected $name = Settings::GATEWAY_ID;

	/** Read the gateway's settings. */
	public function initialize(): void {
		$this->settings = get_option( Settings::GATEWAY_OPTION, array() );
	}

	/** Offered when the gateway is. */
	public function is_active(): bool {
		$gateways = function_exists( 'WC' ) ? WC()->payment_gateways()->payment_gateways() : array();
		return isset( $gateways[ Settings::GATEWAY_ID ] ) && $gateways[ Settings::GATEWAY_ID ]->is_available();
	}

	/**
	 * The script.
	 *
	 * @return string[]
	 */
	public function get_payment_method_script_handles(): array {
		wp_register_script(
			'lataris-pay-blocks',
			plugins_url( 'assets/js/blocks.js', LATARIS_PAY_FILE ),
			array( 'wc-blocks-registry', 'wc-settings', 'wp-element', 'wp-html-entities' ),
			LATARIS_PAY_VERSION,
			true
		);
		return array( 'lataris-pay-blocks' );
	}

	/**
	 * Data for the script: only the title and description, nothing about the connection.
	 *
	 * @return array<string,mixed>
	 */
	public function get_payment_method_data(): array {
		return array(
			'title'       => (string) $this->get_setting( 'title', __( 'Pay with LTR', 'lataris-pay' ) ),
			'description' => (string) $this->get_setting( 'description', '' ),
			'ariaLabel'   => __( 'Pay with LTR', 'lataris-pay' ),
			'supports'    => array( 'products' ),
		);
	}
}
