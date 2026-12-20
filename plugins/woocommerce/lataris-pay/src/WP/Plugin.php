<?php
/**
 * Start-up: the gateway, the block checkout, the LTR currency, the routes, the scheduled check and
 * the admin pages.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use Automattic\WooCommerce\Blocks\Payments\PaymentMethodRegistry;

defined( 'ABSPATH' ) || exit;

/** Bootstrap. */
final class Plugin {

	/** Start, when WooCommerce is present. */
	public static function boot(): void {
		if ( ! class_exists( 'WooCommerce' ) || ! class_exists( 'WC_Payment_Gateway' ) ) {
			return;
		}
		if ( ! self::wc_supported( defined( 'WC_VERSION' ) ? (string) WC_VERSION : '' ) ) {
			add_action( 'admin_notices', array( self::class, 'too_old' ) );
			return;
		}
		add_action( 'init', array( self::class, 'textdomain' ) );

		add_filter( 'woocommerce_payment_gateways', array( self::class, 'gateways' ) );
		add_filter( 'woocommerce_currencies', array( self::class, 'currencies' ) );
		add_filter( 'woocommerce_currency_symbol', array( self::class, 'symbol' ), 10, 2 );
		add_action( 'woocommerce_blocks_payment_method_type_registration', array( self::class, 'blocks' ) );
		add_filter( 'plugin_action_links_' . plugin_basename( LATARIS_PAY_FILE ), array( self::class, 'links' ) );

		Orders::register();
		Rest::register();
		Scheduler::register();
		PaymentBox::register();
		if ( is_admin() ) {
			ConnectionPage::register();
			AdminBox::register();
		}
	}

	/** The oldest WooCommerce the plugin runs on. */
	public const WC_MIN = '8.5';

	/**
	 * Whether this WooCommerce version is one the plugin runs on.
	 *
	 * @param string $version WooCommerce's version.
	 */
	public static function wc_supported( string $version ): bool {
		return '' !== $version && version_compare( $version, self::WC_MIN, '>=' );
	}

	/** The admin notice when WooCommerce is older than WC_MIN. */
	public static function too_old(): void {
		if ( ! current_user_can( 'activate_plugins' ) ) {
			return;
		}
		/* translators: %s: a WooCommerce version number. */
		echo '<div class="notice notice-error"><p>' . esc_html( sprintf( __( 'Lataris Pay for WooCommerce needs WooCommerce %s or later and is not running. Update WooCommerce to take LTR payments.', 'lataris-pay' ), self::WC_MIN ) ) . '</p></div>';
	}

	/** Load translations, if any are installed (at init, as WordPress asks). */
	public static function textdomain(): void {
		load_plugin_textdomain( 'lataris-pay', false, dirname( plugin_basename( LATARIS_PAY_FILE ) ) . '/languages' );
	}

	/**
	 * Add the gateway.
	 *
	 * @param string[] $gateways Gateway classes.
	 * @return string[]
	 */
	public static function gateways( $gateways ): array {
		$gateways   = is_array( $gateways ) ? $gateways : array();
		$gateways[] = Gateway::class;
		return $gateways;
	}

	/**
	 * Add LTR to WooCommerce's currencies.
	 *
	 * @param array<string,string> $currencies Currencies.
	 * @return array<string,string>
	 */
	public static function currencies( $currencies ): array {
		$currencies        = is_array( $currencies ) ? $currencies : array();
		$currencies['LTR'] = __( 'Lataris (LTR)', 'lataris-pay' );
		return $currencies;
	}

	/**
	 * LTR's symbol.
	 *
	 * @param string $symbol   Symbol.
	 * @param string $currency Currency code.
	 */
	public static function symbol( $symbol, $currency ): string {
		return 'LTR' === $currency ? 'LTR' : (string) $symbol;
	}

	/**
	 * Register the block checkout integration.
	 *
	 * @param PaymentMethodRegistry $registry Registry.
	 */
	public static function blocks( $registry ): void {
		if ( class_exists( \Automattic\WooCommerce\Blocks\Payments\Integrations\AbstractPaymentMethodType::class ) ) {
			$registry->register( new BlocksSupport() );
		}
	}

	/**
	 * Links on the plugins screen.
	 *
	 * @param string[] $links Links.
	 * @return string[]
	 */
	public static function links( $links ): array {
		$links = is_array( $links ) ? $links : array();
		array_unshift(
			$links,
			'<a href="' . esc_url( admin_url( 'admin.php?page=wc-settings&tab=checkout&section=' . Settings::GATEWAY_ID ) ) . '">' . esc_html__( 'Settings', 'lataris-pay' ) . '</a>',
			'<a href="' . esc_url( admin_url( 'admin.php?page=' . ConnectionPage::SLUG ) ) . '">' . esc_html__( 'Connection', 'lataris-pay' ) . '</a>'
		);
		return $links;
	}
}
