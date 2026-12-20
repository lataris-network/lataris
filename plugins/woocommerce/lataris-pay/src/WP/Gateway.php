<?php
/**
 * The WooCommerce payment method "LTR (Lataris)".
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\Conversion;
use LatarisPay\Core\AmountException;
use LatarisPay\Core\PaymentPolicy;
use WC_Order;
use WC_Payment_Gateway;

defined( 'ABSPATH' ) || exit;

/** Payment gateway. */
final class Gateway extends WC_Payment_Gateway {

	/** Set up. */
	public function __construct() {
		$this->id                 = Settings::GATEWAY_ID;
		$this->method_title       = __( 'LTR (Lataris)', 'lataris-pay' );
		$this->method_description = __( 'Customers pay in LTR to an address from your own Lataris wallet service. An order counts as paid only once the payment is confirmed in blocks. Refunds are made by hand from your wallet: this plugin never sends coins.', 'lataris-pay' );
		$this->has_fields         = false;
		$this->supports           = array( 'products' );
		$this->init_form_fields();
		$this->init_settings();
		$this->title       = $this->get_option( 'title' );
		$this->description = $this->get_option( 'description' );
		add_action( 'woocommerce_update_options_payment_gateways_' . $this->id, array( $this, 'process_admin_options' ) );
	}

	/** The settings form. */
	public function init_form_fields(): void {
		$levels = array();
		foreach ( PaymentPolicy::LEVELS as $level => $seconds ) {
			$levels[ $level ] = self::level_label( $level );
		}
		$this->form_fields = array(
			'enabled'        => array(
				'title'   => __( 'Enable', 'lataris-pay' ),
				'type'    => 'checkbox',
				'label'   => __( 'Offer payment in LTR at checkout', 'lataris-pay' ),
				'default' => 'no',
			),
			'title'          => array(
				'title'   => __( 'Title', 'lataris-pay' ),
				'type'    => 'text',
				'default' => __( 'Pay with LTR', 'lataris-pay' ),
			),
			'description'    => array(
				'title'   => __( 'Description', 'lataris-pay' ),
				'type'    => 'textarea',
				'default' => __( 'After you place the order, you will see the address and the exact amount to send from your Lataris wallet.', 'lataris-pay' ),
			),
			'rate'           => array(
				'title'       => __( 'Fixed rate', 'lataris-pay' ),
				'type'        => 'text',
				'default'     => '',
				'placeholder' => '0.25',
				'description' => __( 'Used only when the shop currency is not LTR: how much of the shop currency one LTR is worth, as a decimal number (for example 0.25). The rate is stated in the shop currency at the time you save it, and is used only for orders in that currency: in any other currency (a currency switcher, an order made in another currency) payment in LTR is not offered. The rate is applied when an order is placed and stored on the order; the amount in LTR is rounded up to the smallest unit. This plugin never fetches a price from anywhere: change the rate here when you want it to change.', 'lataris-pay' ),
			),
			'rate_currency'  => array(
				'type'    => 'hidden',
				'default' => '',
			),
			'level'          => array(
				'title'       => __( 'When an order counts as paid', 'lataris-pay' ),
				'type'        => 'select',
				'default'     => PaymentPolicy::DEFAULT_LEVEL,
				'options'     => $levels,
				'description' => __( 'The payment must be in a block with enough confirmations and enough of the network\'s work on top. Choose a stricter level for larger orders. A payment that is not yet in a block never counts.', 'lataris-pay' ),
			),
			'expiry_minutes' => array(
				'title'             => __( 'Time to pay (minutes)', 'lataris-pay' ),
				'type'              => 'number',
				'default'           => '60',
				'custom_attributes' => array(
					'min'  => '10',
					'max'  => '1440',
					'step' => '1',
				),
				'description'       => __( 'How long the customer has to send the payment, from 10 minutes to a day. An order with no payment by then is cancelled; a payment that arrives later is left for you to review. Until then an unpaid order keeps its items\' stock reserved (WooCommerce reduces stock when the order goes on hold): use a short time for scarce items.', 'lataris-pay' ),
			),
		);
	}

	/**
	 * A level's name for the settings.
	 *
	 * @param string $level Level.
	 */
	public static function level_label( string $level ): string {
		switch ( $level ) {
			case 'small':
				return __( 'Small orders: about one minute of network work', 'lataris-pay' );
			case 'large':
				return __( 'Large orders: about one hour of network work', 'lataris-pay' );
			default:
				return __( 'Everyday orders: about ten minutes of network work (recommended)', 'lataris-pay' );
		}
	}

	/**
	 * Check the rate when the settings are saved.
	 *
	 * @param string $key   Field key.
	 * @param mixed  $value Posted value.
	 */
	public function validate_rate_field( $key, $value ): string {
		$value = trim( sanitize_text_field( (string) $value ) );
		if ( '' === $value ) {
			return '';
		}
		$stated = strtoupper( (string) $this->get_option( 'rate_currency' ) );
		$shop   = strtoupper( (string) get_option( 'woocommerce_currency' ) );
		if ( $value === (string) $this->get_option( 'rate' ) && '' !== $stated && $stated !== $shop ) {
			// The same number, set for another currency: never take it as a rate in the new one.
			/* translators: 1: the currency the rate was set in, 2: the shop currency now. */
			\WC_Admin_Settings::add_error( sprintf( __( 'The fixed rate was set for %1$s, and the shop currency is now %2$s. The rate was removed: enter the rate in %2$s.', 'lataris-pay' ), $stated, $shop ) );
			return '';
		}
		try {
			Conversion::rate( $value );
		} catch ( AmountException $e ) {
			\WC_Admin_Settings::add_error( __( 'The fixed rate was not saved: write a number greater than zero with at most 8 decimals, for example 0.25.', 'lataris-pay' ) );
			return (string) $this->get_option( 'rate' );
		}
		return $value;
	}

	/**
	 * The currency the rate is stated in: always the shop currency at the time of saving, whatever
	 * was posted.
	 *
	 * @param string $key   Field key.
	 * @param mixed  $value Posted value (ignored).
	 */
	public function validate_rate_currency_field( $key, $value ): string {
		return strtoupper( (string) get_option( 'woocommerce_currency' ) );
	}

	/**
	 * Keep the time to pay within its range.
	 *
	 * @param string $key   Field key.
	 * @param mixed  $value Posted value.
	 */
	public function validate_expiry_minutes_field( $key, $value ): string {
		return (string) max( 10, min( 1440, absint( $value ) ) );
	}

	/** Offered only when it can work: connected, and the currency shown is LTR or the rate's own. */
	public function is_available(): bool {
		if ( ! parent::is_available() || ! Settings::ready() ) {
			return false;
		}
		return Settings::payable_in( get_woocommerce_currency() );
	}

	/** Settings page: a line about the connection above the form. */
	public function admin_options(): void {
		echo '<h2>' . esc_html( $this->get_method_title() ) . '</h2>';
		echo wp_kses_post( wpautop( $this->get_method_description() ) );
		$url = admin_url( 'admin.php?page=' . ConnectionPage::SLUG );
		if ( ! Settings::ready() ) {
			echo '<div class="notice notice-warning inline"><p>' . esc_html__( 'The connection to your wallet service is not set up yet, so this payment method is not offered.', 'lataris-pay' ) . ' <a href="' . esc_url( $url ) . '">' . esc_html__( 'Set up the connection', 'lataris-pay' ) . '</a></p></div>';
		} else {
			echo '<p><a href="' . esc_url( $url ) . '">' . esc_html__( 'Connection to the wallet service', 'lataris-pay' ) . '</a></p>';
		}
		if ( '' !== Settings::rate() ) {
			$stated = Settings::rate_currency();
			$shop   = strtoupper( (string) get_option( 'woocommerce_currency' ) );
			if ( '' === $stated || $stated !== $shop ) {
				echo '<div class="notice notice-warning inline"><p>' . esc_html__( 'The fixed rate is not stated in the shop currency, so it is not used. Enter the rate again and save.', 'lataris-pay' ) . '</p></div>';
			} else {
				/* translators: %1$s: currency code. */
				echo '<p>' . esc_html( sprintf( __( 'The fixed rate is stated in %1$s and is used only for orders in %1$s.', 'lataris-pay' ), $stated ) ) . '</p>';
			}
		}
		echo '<table class="form-table">';
		$this->generate_settings_html( $this->get_form_fields(), true );
		echo '</table>';
	}

	/**
	 * Place the order: make its payment request, or tell the customer why not.
	 *
	 * @param int $order_id Order id.
	 * @return array<string,string>
	 */
	public function process_payment( $order_id ): array {
		$order = wc_get_order( $order_id );
		if ( ! $order instanceof WC_Order ) {
			return array( 'result' => 'failure' );
		}
		try {
			Orders::start( $order );
		} catch ( CheckoutError $e ) {
			wc_add_notice( $e->getMessage(), 'error' );
			return array( 'result' => 'failure' );
		}
		if ( function_exists( 'WC' ) && WC()->cart ) {
			WC()->cart->empty_cart();
		}
		return array(
			'result'   => 'success',
			'redirect' => $this->get_return_url( $order ),
		);
	}
}
