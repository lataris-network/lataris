<?php
/**
 * Plugin Name:          Lataris Pay for WooCommerce
 * Description:          Accept LTR through your own Lataris wallet service (ltr-walletd): one payment request per order, paid only once the payment is confirmed in blocks.
 * Version:              0.1.0
 * Requires at least:    6.7
 * Requires PHP:         8.1
 * Requires Plugins:     woocommerce
 * Author:               The Lataris developers
 * License:              GPLv2 or later
 * License URI:          https://www.gnu.org/licenses/gpl-2.0.html
 * Text Domain:          lataris-pay
 * Domain Path:          /languages
 * WC requires at least: 8.5
 *
 * @package LatarisPay
 */

defined( 'ABSPATH' ) || exit;

define( 'LATARIS_PAY_CORE', true );
define( 'LATARIS_PAY_VERSION', '0.1.0' );
define( 'LATARIS_PAY_FILE', __FILE__ );
define( 'LATARIS_PAY_DIR', __DIR__ );

spl_autoload_register(
	static function ( string $class ): void {
		if ( 0 !== strpos( $class, 'LatarisPay\\' ) ) {
			return;
		}
		$rel  = str_replace( '\\', '/', substr( $class, strlen( 'LatarisPay\\' ) ) );
		$file = LATARIS_PAY_DIR . '/src/' . $rel . '.php';
		if ( 1 === preg_match( '#\A[A-Za-z0-9/]+\z#', $rel ) && is_file( $file ) ) {
			require_once $file;
		}
	}
);

// Amounts are integers of units up to 2.1 x 10^15: a 64-bit PHP is required.
if ( PHP_INT_SIZE < 8 ) {
	add_action(
		'admin_notices',
		static function (): void {
			echo '<div class="notice notice-error"><p>' . esc_html__( 'Lataris Pay needs a 64-bit PHP and has not started.', 'lataris-pay' ) . '</p></div>';
		}
	);
	return;
}

add_action(
	'before_woocommerce_init',
	static function (): void {
		if ( class_exists( \Automattic\WooCommerce\Utilities\FeaturesUtil::class ) ) {
			\Automattic\WooCommerce\Utilities\FeaturesUtil::declare_compatibility( 'custom_order_tables', __FILE__, true );
			\Automattic\WooCommerce\Utilities\FeaturesUtil::declare_compatibility( 'cart_checkout_blocks', __FILE__, true );
		}
	}
);

add_action( 'plugins_loaded', array( \LatarisPay\WP\Plugin::class, 'boot' ) );
register_deactivation_hook( __FILE__, array( \LatarisPay\WP\Scheduler::class, 'unschedule' ) );
