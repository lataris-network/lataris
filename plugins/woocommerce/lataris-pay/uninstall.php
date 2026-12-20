<?php
/**
 * Uninstall: removes the plugin's settings (the connection, with its credential and webhook
 * secret, and the payment settings), its webhook replay records and locks, and its scheduled
 * check, on every site of a multisite network. Orders keep their payment details: they are the
 * shop's records.
 *
 * @package LatarisPay
 */

defined( 'WP_UNINSTALL_PLUGIN' ) || exit;

/**
 * Remove this plugin's rows from the current site.
 */
$lataris_pay_clean = static function (): void {
	global $wpdb;
	delete_option( 'lataris_pay_connection' );
	delete_option( 'woocommerce_lataris_pay_settings' );
	// phpcs:disable WordPress.DB.DirectDatabaseQuery -- one-time clean-up of this plugin's own rows.
	$wpdb->query( $wpdb->prepare( "DELETE FROM {$wpdb->options} WHERE option_name LIKE %s OR option_name LIKE %s OR option_name LIKE %s", $wpdb->esc_like( '_transient_ltrpay_wh_' ) . '%', $wpdb->esc_like( '_transient_timeout_ltrpay_wh_' ) . '%', $wpdb->esc_like( 'ltrpay_lock_' ) . '%' ) );
	// phpcs:enable
	if ( function_exists( 'as_unschedule_all_actions' ) ) {
		as_unschedule_all_actions( 'lataris_pay_sweep', array(), 'lataris-pay' );
	}
};

if ( is_multisite() ) {
	// Every site of the network has its own settings and scheduled check.
	foreach ( get_sites(
		array(
			'fields' => 'ids',
			'number' => 0,
		)
	) as $lataris_pay_site ) {
		switch_to_blog( (int) $lataris_pay_site );
		$lataris_pay_clean();
		restore_current_blog();
	}
} else {
	$lataris_pay_clean();
}
