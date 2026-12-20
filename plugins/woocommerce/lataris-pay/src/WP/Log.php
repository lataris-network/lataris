<?php
/**
 * The plugin's log lines, in WooCommerce's log (source `lataris-pay`). Messages name what failed;
 * they never hold the credential or the webhook secret.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

defined( 'ABSPATH' ) || exit;

/** Logging. */
final class Log {

	/**
	 * Log a warning.
	 *
	 * @param string $message Message.
	 */
	public static function warning( string $message ): void {
		if ( function_exists( 'wc_get_logger' ) ) {
			wc_get_logger()->warning( $message, array( 'source' => 'lataris-pay' ) );
		}
	}
}
