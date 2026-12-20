<?php
/**
 * The plugin's settings, in two places:
 * - the connection (wallet URL, network, credential, webhook secret) in the option
 *   `lataris_pay_connection`, which only an administrator (`manage_options`; on a multisite network a
 *   network administrator, `manage_network_options`) can change, on its own
 *   page (ConnectionPage);
 * - the payment settings (title, rate, level, expiry) in WooCommerce's gateway settings.
 *
 * The credential and the webhook secret are never printed, logged or sent to a browser.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\Conversion;
use LatarisPay\Core\AmountException;
use LatarisPay\Core\PaymentPolicy;
use LatarisPay\Core\WalletClient;
use LatarisPay\Core\WalletException;
use LatarisPay\Core\WalletUrl;
use LatarisPay\Core\WebhookVerifier;

defined( 'ABSPATH' ) || exit;

/** Settings access. */
final class Settings {

	/** The connection option. */
	public const OPTION = 'lataris_pay_connection';

	/** The gateway's id. */
	public const GATEWAY_ID = 'lataris_pay';

	/** WooCommerce's option for the gateway's settings. */
	public const GATEWAY_OPTION = 'woocommerce_lataris_pay_settings';

	/** Networks as the wallet service names them. */
	public const NETWORKS = array( 'main', 'devnet', 'regtest' );

	/** The wallet service's default URL on each network. */
	public const DEFAULT_URLS = array(
		'main'    => 'http://127.0.0.1:47334/',
		'devnet'  => 'http://127.0.0.1:47434/',
		'regtest' => 'http://127.0.0.1:47534/',
	);

	/**
	 * The connection settings, with defaults.
	 *
	 * @return array{url:string,network:string,credential_mode:string,cookie_file:string,credential:string,webhook_secret:string}
	 */
	public static function connection(): array {
		$o = get_option( self::OPTION, array() );
		$o = is_array( $o ) ? $o : array();
		return array(
			'url'             => is_string( $o['url'] ?? null ) ? $o['url'] : '',
			'network'         => in_array( $o['network'] ?? '', self::NETWORKS, true ) ? $o['network'] : 'main',
			'credential_mode' => 'value' === ( $o['credential_mode'] ?? '' ) ? 'value' : 'cookie_file',
			'cookie_file'     => is_string( $o['cookie_file'] ?? null ) ? $o['cookie_file'] : '',
			'credential'      => is_string( $o['credential'] ?? null ) ? $o['credential'] : '',
			'webhook_secret'  => is_string( $o['webhook_secret'] ?? null ) ? $o['webhook_secret'] : '',
		);
	}

	/** The shop's network. */
	public static function network(): string {
		return self::connection()['network'];
	}

	/** The webhook secret ('' when not set). */
	public static function webhook_secret(): string {
		return self::connection()['webhook_secret'];
	}

	/** Whether the wallet URL and a credential source are set. */
	public static function ready(): bool {
		$c = self::connection();
		if ( null === WalletUrl::normalize( $c['url'] ) ) {
			return false;
		}
		return 'value' === $c['credential_mode'] ? '' !== $c['credential'] : '' !== $c['cookie_file'];
	}

	/**
	 * One gateway setting.
	 *
	 * @param string $key     Key.
	 * @param string $default Default.
	 */
	public static function gateway( string $key, string $default = '' ): string {
		$o = get_option( self::GATEWAY_OPTION, array() );
		$v = is_array( $o ) ? ( $o[ $key ] ?? $default ) : $default;
		return is_string( $v ) ? $v : $default;
	}

	/** The merchant's level (small, everyday, large). */
	public static function level(): string {
		$l = self::gateway( 'level', PaymentPolicy::DEFAULT_LEVEL );
		return isset( PaymentPolicy::LEVELS[ $l ] ) ? $l : PaymentPolicy::DEFAULT_LEVEL;
	}

	/** Seconds an invoice waits for payment (10 minutes to a day; the filter may set any value the wallet accepts). */
	public static function expiry(): int {
		$minutes = (int) self::gateway( 'expiry_minutes', '60' );
		$seconds = max( 10, min( 1440, $minutes ) ) * 60;
		/**
		 * Seconds a new payment request waits for payment.
		 *
		 * @param int $seconds Seconds (the wallet service accepts 1 to 31,536,000).
		 */
		$seconds = (int) apply_filters( 'lataris_pay_invoice_expiry', $seconds );
		return max( 1, min( 31536000, $seconds ) );
	}

	/** The fixed rate as typed ('' when none). */
	public static function rate(): string {
		return trim( self::gateway( 'rate', '' ) );
	}

	/** The currency the fixed rate is stated in ('' when none was recorded). */
	public static function rate_currency(): string {
		return strtoupper( trim( self::gateway( 'rate_currency', '' ) ) );
	}

	/**
	 * Whether an order or a page in `$currency` can be paid in LTR: the currency is LTR, or a fixed
	 * rate is set and stated in that very currency. A rate is never applied to another currency
	 * (a currency switcher, an order made in another currency, a changed base currency).
	 *
	 * @param string $currency Currency code.
	 */
	public static function payable_in( string $currency ): bool {
		if ( self::currency_is_ltr( $currency ) ) {
			return true;
		}
		return '' !== self::rate() && '' !== self::rate_currency() && self::rate_currency() === strtoupper( $currency );
	}

	/** Whether the shop's currency is LTR. */
	public static function currency_is_ltr( string $currency ): bool {
		return 'LTR' === $currency;
	}

	/**
	 * An amount in the shop's currency as LTR units, rounded up; throws when it cannot be converted.
	 *
	 * @param string $total    The total as a decimal string.
	 * @param string $currency The currency code.
	 * @throws AmountException When the total or the rate cannot be used.
	 */
	public static function units_for( string $total, string $currency ): int {
		if ( self::currency_is_ltr( $currency ) ) {
			return Conversion::ltr_total_to_units( $total );
		}
		if ( ! self::payable_in( $currency ) ) {
			throw new AmountException( 'no fixed rate is set for ' . $currency . ' (the rate is for ' . ( '' === self::rate_currency() ? 'no recorded currency' : self::rate_currency() ) . ')' );
		}
		return Conversion::fiat_total_to_units( $total, self::rate() );
	}

	/**
	 * A WooCommerce amount (string or number) as a plain decimal string.
	 *
	 * @param mixed $value The amount as WooCommerce stores it.
	 */
	public static function decimal_string( $value ): string {
		$text = is_string( $value ) ? $value : ( is_int( $value ) ? (string) $value : wc_format_decimal( $value ) );
		return (string) wc_format_decimal( $text );
	}

	/**
	 * The wallet client for the configured service.
	 *
	 * @throws WalletException With kind NOT_CONFIGURED when the URL is not set.
	 */
	public static function client(): WalletClient {
		$c   = self::connection();
		$url = WalletUrl::normalize( $c['url'] );
		if ( null === $url ) {
			throw new WalletException( WalletException::NOT_CONFIGURED, 'no wallet service URL is set' );
		}
		return new WalletClient( $url, array( self::class, 'credential' ), new WpTransport(), $c['network'] );
	}

	/**
	 * `user:password` for the wallet service: the pasted credential, or the cookie file read now
	 * (the wallet service writes a new cookie each time it starts).
	 *
	 * @throws WalletException With kind CREDENTIAL when none can be read.
	 */
	public static function credential(): string {
		$c = self::connection();
		if ( 'value' === $c['credential_mode'] ) {
			if ( '' === $c['credential'] ) {
				throw new WalletException( WalletException::CREDENTIAL, 'no credential is stored' );
			}
			return $c['credential'];
		}
		if ( ! self::cookie_allowed( $c['url'] ) ) {
			throw new WalletException( WalletException::CREDENTIAL, 'a cookie file is read only for a wallet service on this server' );
		}
		return self::read_cookie( $c['cookie_file'] );
	}

	/**
	 * Whether a cookie file may be read for a wallet service at `$url`: only on this machine, so
	 * that what the file holds never leaves the server.
	 *
	 * @param string $url The wallet service's URL.
	 */
	public static function cookie_allowed( string $url ): bool {
		return '' !== $url && 'loopback' === WalletUrl::where( $url );
	}

	/**
	 * Read a wallet service cookie file: only a file named `.cookie`, at most 256 bytes, holding
	 * `__cookie__:` and 64 hex digits. Nothing of the file is ever shown.
	 *
	 * @param string $path Absolute path.
	 * @throws WalletException With kind CREDENTIAL when it cannot be used.
	 */
	public static function read_cookie( string $path ): string {
		if ( '' === $path || '.cookie' !== basename( $path ) || ! path_is_absolute( $path ) ) {
			throw new WalletException( WalletException::CREDENTIAL, 'the cookie file path must be an absolute path to a file named .cookie' );
		}
		if ( ! is_file( $path ) || ! is_readable( $path ) || filesize( $path ) > 256 ) {
			throw new WalletException( WalletException::CREDENTIAL, 'the cookie file cannot be read by the web server (is ltr-walletd running, and may this user read its cookie?)' );
		}
		$text = trim( (string) file_get_contents( $path ) ); // phpcs:ignore WordPress.WP.AlternativeFunctions.file_get_contents_file_get_contents -- a local file.
		if ( 1 !== preg_match( '/\A__cookie__:[0-9a-f]{64}\z/', $text ) ) {
			throw new WalletException( WalletException::CREDENTIAL, 'the cookie file does not hold a wallet service cookie' );
		}
		return $text;
	}

	/** Whether the webhook secret is set and well formed. */
	public static function webhook_ready(): bool {
		return WebhookVerifier::secret_ok( self::webhook_secret() );
	}

	/** The URL the wallet service should post webhooks to. */
	public static function webhook_url(): string {
		return rest_url( Rest::NS . '/webhook' );
	}
}
