<?php
/**
 * A short-lived lock per order, so a webhook, the scheduled check and a customer's status page
 * never act on the same order at once: one INSERT IGNORE into the options table, which succeeds
 * for one caller only. A lock older than its lifetime is taken over (compare and delete).
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

defined( 'ABSPATH' ) || exit;

/** Database lock. */
final class Lock {

	/**
	 * Take the lock `$name` for `$ttl` seconds. Returns the holder's token, to release it with, or
	 * null when someone else holds it. The row holds the expiry and the token (`expiry:token`).
	 *
	 * @param string $name Name.
	 * @param int    $ttl  Seconds.
	 */
	public static function acquire( string $name, int $ttl = 60 ): ?string {
		global $wpdb;
		$key   = 'ltrpay_lock_' . $name;
		$token = bin2hex( random_bytes( 16 ) );
		for ( $try = 0; $try < 2; $try++ ) {
			// phpcs:ignore WordPress.DB.DirectDatabaseQuery -- an atomic insert is the lock; no cache may answer for it.
			$done = $wpdb->query( $wpdb->prepare( "INSERT IGNORE INTO {$wpdb->options} (option_name, option_value, autoload) VALUES (%s, %s, 'off')", $key, ( time() + $ttl ) . ':' . $token ) );
			if ( 1 === $done ) {
				return $token;
			}
			// phpcs:ignore WordPress.DB.DirectDatabaseQuery
			$held = $wpdb->get_var( $wpdb->prepare( "SELECT option_value FROM {$wpdb->options} WHERE option_name = %s", $key ) );
			if ( null === $held || (int) explode( ':', (string) $held )[0] >= time() ) {
				return null;
			}
			// Stale: remove it only if nobody took it over meanwhile, then try once more.
			// phpcs:ignore WordPress.DB.DirectDatabaseQuery
			$wpdb->query( $wpdb->prepare( "DELETE FROM {$wpdb->options} WHERE option_name = %s AND option_value = %s", $key, $held ) );
		}
		return null;
	}

	/**
	 * Release the lock `$name`, only if `$token` still holds it (a lock that ran out and was taken
	 * over belongs to its new holder).
	 *
	 * @param string $name  Name.
	 * @param string $token The token acquire() gave.
	 */
	public static function release( string $name, string $token ): void {
		global $wpdb;
		// phpcs:ignore WordPress.DB.DirectDatabaseQuery
		$wpdb->query( $wpdb->prepare( "DELETE FROM {$wpdb->options} WHERE option_name = %s AND option_value LIKE %s", 'ltrpay_lock_' . $name, '%:' . $wpdb->esc_like( $token ) ) );
	}
}
