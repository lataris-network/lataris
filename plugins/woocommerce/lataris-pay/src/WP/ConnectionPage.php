<?php
/**
 * WooCommerce > Lataris connection: the wallet service's URL, the network, the credential and the
 * webhook secret. Administrators only, every action behind a nonce: `manage_options` on a single
 * site, and on a multisite network only network administrators (`manage_network_options`), since
 * the credential reaches a wallet service on the server that every site shares. The credential and
 * the secret are write-only: the page says whether they are set, never what they are.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\WalletException;
use LatarisPay\Core\WalletUrl;
use LatarisPay\Core\WebhookVerifier;

defined( 'ABSPATH' ) || exit;

/** Connection settings page. */
final class ConnectionPage {

	/** Page slug. */
	public const SLUG = 'lataris-pay-connection';

	/** The capability that may see and change the connection. */
	public static function cap(): string {
		return is_multisite() ? 'manage_network_options' : 'manage_options';
	}

	/** Hook in. */
	public static function register(): void {
		add_action( 'admin_menu', array( self::class, 'menu' ) );
		add_action( 'admin_post_lataris_pay_save', array( self::class, 'save' ) );
		add_action( 'admin_post_lataris_pay_test', array( self::class, 'test' ) );
		add_action( 'admin_post_lataris_pay_fetch_secret', array( self::class, 'fetch_secret' ) );
	}

	/** The menu entry under WooCommerce. */
	public static function menu(): void {
		add_submenu_page( 'woocommerce', __( 'Lataris connection', 'lataris-pay' ), __( 'Lataris connection', 'lataris-pay' ), self::cap(), self::SLUG, array( self::class, 'render' ) );
	}

	/**
	 * Back to the page with a message code.
	 *
	 * @param string $code Message code.
	 */
	private static function back( string $code ): void {
		wp_safe_redirect( add_query_arg( array( 'page' => self::SLUG, 'ltrpay_msg' => $code ), admin_url( 'admin.php' ) ) );
		exit;
	}

	/**
	 * Refuse anyone but an administrator with a valid nonce.
	 *
	 * @param string $action Nonce action.
	 */
	private static function guard( string $action ): void {
		if ( ! current_user_can( self::cap() ) ) {
			wp_die( esc_html__( 'You are not allowed to change the Lataris connection.', 'lataris-pay' ), '', array( 'response' => 403 ) );
		}
		check_admin_referer( $action );
	}

	/** Save the settings. */
	public static function save(): void {
		self::guard( 'lataris_pay_save' );
		self::back( self::save_result( $_POST ) ); // phpcs:ignore WordPress.Security.NonceVerification.Missing -- checked in guard().
	}

	/**
	 * Check and store the submitted settings; returns the message code. Nothing is stored unless
	 * every field is acceptable.
	 *
	 * @param array<string,mixed> $post The submitted form.
	 */
	public static function save_result( array $post ): string {
		$old = Settings::connection();
		$new = $old;
		$url = isset( $post['url'] ) ? trim( sanitize_text_field( wp_unslash( $post['url'] ) ) ) : '';
		if ( '' === $url ) {
			$new['url'] = '';
		} else {
			$norm = WalletUrl::normalize( $url );
			if ( null === $norm ) {
				return 'bad_url';
			}
			if ( 0 === strpos( $norm, 'http://' ) && 'other' === WalletUrl::where( $norm ) ) {
				return 'plain_http';
			}
			$new['url'] = $norm;
		}
		$network = isset( $post['network'] ) ? sanitize_key( wp_unslash( $post['network'] ) ) : 'main';
		if ( in_array( $network, Settings::NETWORKS, true ) ) {
			$new['network'] = $network;
		}
		if ( $new['network'] !== $old['network'] && empty( $post['confirm_network'] ) && array() !== Orders::open_ids( 1 ) ) {
			// Orders on the current network would no longer be checked: the administrator confirms.
			return 'network_open_orders';
		}
		$new['credential_mode'] = ( isset( $post['credential_mode'] ) && 'value' === $post['credential_mode'] ) ? 'value' : 'cookie_file';
		$cookie                 = isset( $post['cookie_file'] ) ? trim( sanitize_text_field( wp_unslash( $post['cookie_file'] ) ) ) : '';
		if ( '' !== $cookie && ( '.cookie' !== basename( $cookie ) || ! path_is_absolute( $cookie ) ) ) {
			return 'bad_cookie_path';
		}
		$new['cookie_file'] = $cookie;
		if ( 'cookie_file' === $new['credential_mode'] && '' !== $new['url'] && ! Settings::cookie_allowed( $new['url'] ) ) {
			// A cookie file read on this server is sent only to a wallet service on this server.
			return 'cookie_needs_loopback';
		}
		// Write-only fields: empty keeps what is stored; the box "forget" clears it.
		$cred = isset( $post['credential'] ) ? trim( (string) wp_unslash( $post['credential'] ) ) : ''; // Checked against a strict pattern below; sanitising could change a password.
		if ( '' !== $cred ) {
			if ( 1 !== preg_match( '/\A[\x21-\x39\x3b-\x7e]{1,128}:[\x21-\x7e]{1,256}\z/', $cred ) ) {
				return 'bad_credential';
			}
			$new['credential'] = $cred;
		} elseif ( ! empty( $post['forget_credential'] ) ) {
			$new['credential'] = '';
		}
		$secret = isset( $post['webhook_secret'] ) ? strtolower( trim( sanitize_text_field( wp_unslash( $post['webhook_secret'] ) ) ) ) : '';
		if ( '' !== $secret ) {
			if ( ! WebhookVerifier::secret_ok( $secret ) ) {
				return 'bad_secret';
			}
			$new['webhook_secret'] = $secret;
		} elseif ( ! empty( $post['forget_secret'] ) ) {
			$new['webhook_secret'] = '';
		}
		update_option( Settings::OPTION, $new, false );
		return 'saved';
	}

	/** Check the connection: reach the service, compare its network, report the wallet's kind and webhooks. */
	public static function test(): void {
		self::guard( 'lataris_pay_test' );
		try {
			$client = Settings::client();
			$info   = $client->wallet_info();
		} catch ( WalletException $e ) {
			Log::warning( 'connection check: ' . $e->kind . ': ' . $e->getMessage() );
			self::back( 'test_' . $e->kind );
		}
		if ( $info['network'] !== Settings::network() ) {
			self::back( 'test_network' );
		}
		if ( true !== $info['loaded'] ) {
			self::back( 'test_not_loaded' );
		}
		$kind = is_string( $info['kind'] ?? null ) ? $info['kind'] : '';
		try {
			$hooks = $client->webhook_info();
		} catch ( WalletException $e ) {
			$hooks = array( 'enabled' => false );
		}
		$code = 'watchonly' === $kind ? 'test_ok_watch' : 'test_ok_spend';
		self::back( $code . ( true === $hooks['enabled'] ? '' : '_nohooks' ) );
	}

	/** Fetch the webhook secret from the wallet service and store it (never shown). */
	public static function fetch_secret(): void {
		self::guard( 'lataris_pay_fetch_secret' );
		try {
			$secret = Settings::client()->webhook_secret();
		} catch ( WalletException $e ) {
			Log::warning( 'webhook secret: ' . $e->kind . ': ' . $e->getMessage() );
			self::back( 'secret_failed' );
		}
		$c                   = Settings::connection();
		$c['webhook_secret'] = $secret;
		update_option( Settings::OPTION, $c, false );
		self::back( 'secret_saved' );
	}

	/**
	 * The message for a code.
	 *
	 * @param string $code Code.
	 * @return array{0:string,1:string} Type (success, warning, error) and text.
	 */
	private static function message( string $code ): array {
		switch ( $code ) {
			case 'saved':
				return array( 'success', __( 'The connection settings were saved.', 'lataris-pay' ) );
			case 'bad_url':
				return array( 'error', __( 'Not saved: the wallet service URL must be http:// or https:// with a host and an optional port, and nothing after it (for example http://127.0.0.1:47334/).', 'lataris-pay' ) );
			case 'plain_http':
				return array( 'error', __( 'Not saved: plain http:// is accepted only for this computer (127.0.0.1) or a private network address. For any other address, put the wallet service behind https://.', 'lataris-pay' ) );
			case 'network_open_orders':
				return array( 'error', __( 'Not saved: orders are still watched on the current network (listed under Network). Their payment requests are in the current network\'s wallet, so after the change they are no longer checked until the network is set back. Tick "Change the network anyway" to confirm.', 'lataris-pay' ) );
			case 'cookie_needs_loopback':
				return array( 'error', __( 'Not saved: a cookie file is read only for a wallet service on this server (127.0.0.1, ::1 or localhost). For a wallet service elsewhere, paste a credential instead.', 'lataris-pay' ) );
			case 'bad_cookie_path':
				return array( 'error', __( 'Not saved: the cookie file must be given as a full path to the file named .cookie in the wallet folder.', 'lataris-pay' ) );
			case 'bad_credential':
				return array( 'error', __( 'Not saved: the credential must be written as name:password, without spaces.', 'lataris-pay' ) );
			case 'bad_secret':
				return array( 'error', __( 'Not saved: the webhook secret must be the 64 characters printed by ltr-wallet-cli invoice webhook-secret.', 'lataris-pay' ) );
			case 'test_ok_watch':
				return array( 'success', __( 'Connected. The wallet service is on the network chosen here and its wallet is watch-only, so it cannot spend. Webhooks are on.', 'lataris-pay' ) );
			case 'test_ok_watch_nohooks':
				return array( 'warning', __( 'Connected. The wallet is watch-only, so it cannot spend. Webhooks are off: orders are still checked every minute, but payments are noticed sooner with webhooks on.', 'lataris-pay' ) );
			case 'test_ok_spend':
				return array( 'warning', __( 'Connected, and webhooks are on. This wallet holds keys: the credential stored here could spend from it while it is unlocked. Use a watch-only wallet for the shop.', 'lataris-pay' ) );
			case 'test_ok_spend_nohooks':
				return array( 'warning', __( 'Connected, but webhooks are off and this wallet holds keys: the credential stored here could spend from it while it is unlocked. Use a watch-only wallet for the shop, and turn webhooks on.', 'lataris-pay' ) );
			case 'test_network':
				return array( 'error', __( 'The wallet service is on another network than the one chosen here. No order will be taken until they match.', 'lataris-pay' ) );
			case 'test_not_loaded':
				return array( 'error', __( 'The wallet service is running but has no wallet loaded.', 'lataris-pay' ) );
			case 'test_unreachable':
				return array( 'error', __( 'The wallet service could not be reached at this URL. Is ltr-walletd running, and may the web server connect to it?', 'lataris-pay' ) );
			case 'test_auth':
				return array( 'error', __( 'The wallet service refused the credential. If you pasted the cookie, it changes each time ltr-walletd starts: paste the new one, or read the cookie file instead.', 'lataris-pay' ) );
			case 'test_credential':
				return array( 'error', __( 'The credential could not be read. Check the cookie file path and that the web server may read the file.', 'lataris-pay' ) );
			case 'test_not_configured':
				return array( 'error', __( 'Set the wallet service URL first.', 'lataris-pay' ) );
			case 'secret_saved':
				return array( 'success', __( 'The webhook secret was fetched from the wallet service and stored.', 'lataris-pay' ) );
			case 'secret_failed':
				return array( 'error', __( 'The webhook secret could not be fetched. Check the connection first.', 'lataris-pay' ) );
			default:
				return array( 'error', __( 'The wallet service gave an answer this plugin could not use. The details are in the WooCommerce log (source lataris-pay).', 'lataris-pay' ) );
		}
	}

	/** The page. */
	public static function render(): void {
		if ( ! current_user_can( self::cap() ) ) {
			return;
		}
		$c = Settings::connection();
		echo '<div class="wrap"><h1>' . esc_html__( 'Lataris connection', 'lataris-pay' ) . '</h1>';
		// phpcs:ignore WordPress.Security.NonceVerification.Recommended -- display only.
		$code = isset( $_GET['ltrpay_msg'] ) ? sanitize_key( wp_unslash( $_GET['ltrpay_msg'] ) ) : '';
		if ( '' !== $code ) {
			list( $type, $text ) = self::message( $code );
			echo '<div class="notice notice-' . esc_attr( $type ) . '"><p>' . esc_html( $text ) . '</p></div>';
		}
		echo '<div class="notice notice-info inline"><p>' . esc_html__( 'The wallet service has a single credential, and it has every right, spending included, while the wallet is unlocked. Connect this shop to a watch-only wallet: it makes payment requests and sees payments, but holds no keys and cannot spend.', 'lataris-pay' ) . '</p></div>';

		echo '<form method="post" action="' . esc_url( admin_url( 'admin-post.php' ) ) . '">';
		wp_nonce_field( 'lataris_pay_save' );
		echo '<input type="hidden" name="action" value="lataris_pay_save">';
		echo '<table class="form-table" role="presentation"><tbody>';

		echo '<tr><th scope="row"><label for="ltrpay-url">' . esc_html__( 'Wallet service URL', 'lataris-pay' ) . '</label></th><td>';
		echo '<input type="url" class="regular-text code" id="ltrpay-url" name="url" value="' . esc_attr( $c['url'] ) . '" placeholder="' . esc_attr( Settings::DEFAULT_URLS[ $c['network'] ] ) . '">';
		echo '<p class="description">' . esc_html__( 'Where ltr-walletd answers, normally on this computer (http://127.0.0.1:47334/ on the main network). Plain http:// is accepted only for this computer or a private network address; anything else must be https://.', 'lataris-pay' ) . '</p></td></tr>';

		echo '<tr><th scope="row"><label for="ltrpay-network">' . esc_html__( 'Network', 'lataris-pay' ) . '</label></th><td><select id="ltrpay-network" name="network">';
		$names = array(
			'main'    => __( 'Main network', 'lataris-pay' ),
			'devnet'  => __( 'Test network', 'lataris-pay' ),
			'regtest' => __( 'Local test network (regtest)', 'lataris-pay' ),
		);
		foreach ( $names as $value => $label ) {
			echo '<option value="' . esc_attr( $value ) . '"' . selected( $c['network'], $value, false ) . '>' . esc_html( $label ) . '</option>';
		}
		echo '</select>';
		$open = Orders::open_ids( 20 );
		if ( array() !== $open ) {
			$links = array();
			foreach ( $open as $id ) {
				$o       = wc_get_order( $id );
				$links[] = $o instanceof \WC_Order ? '<a href="' . esc_url( $o->get_edit_order_url() ) . '">#' . esc_html( $o->get_order_number() ) . '</a>' : '#' . (int) $id;
			}
			/* translators: %s: a list of order numbers. */
			echo '<p class="description">' . sprintf( esc_html__( 'Orders still watched on this network: %s. If the network is changed, they are no longer checked until it is set back.', 'lataris-pay' ), implode( ', ', $links ) ) . ( count( $open ) >= 20 ? ' …' : '' ) . '</p>'; // phpcs:ignore WordPress.Security.EscapeOutput.OutputNotEscaped -- each link is escaped above.
			echo '<label><input type="checkbox" name="confirm_network" value="1"> ' . esc_html__( 'Change the network anyway', 'lataris-pay' ) . '</label>';
		}
		echo '</td></tr>';

		echo '<tr><th scope="row">' . esc_html__( 'Credential', 'lataris-pay' ) . '</th><td><fieldset>';
		echo '<label><input type="radio" name="credential_mode" value="cookie_file"' . checked( $c['credential_mode'], 'cookie_file', false ) . '> ' . esc_html__( 'Read the cookie file each time (recommended when the web server may read it)', 'lataris-pay' ) . '</label><br>';
		echo '<input type="text" class="regular-text code" name="cookie_file" value="' . esc_attr( $c['cookie_file'] ) . '" placeholder="/var/lib/lataris/shop-wallet/.cookie" aria-label="' . esc_attr__( 'Cookie file path', 'lataris-pay' ) . '"><br>';
		echo '<label><input type="radio" name="credential_mode" value="value"' . checked( $c['credential_mode'], 'value', false ) . '> ' . esc_html__( 'Store a credential here', 'lataris-pay' ) . '</label><br>';
		$has_credential = '' !== $c['credential']; // Only whether one is stored is ever shown.
		echo '<input type="password" class="regular-text code" name="credential" value="" autocomplete="new-password" placeholder="' . esc_attr( $has_credential ? __( 'Stored; leave empty to keep it', 'lataris-pay' ) : __( 'Not set', 'lataris-pay' ) ) . '" aria-label="' . esc_attr__( 'Credential', 'lataris-pay' ) . '">';
		if ( $has_credential ) {
			echo ' <label><input type="checkbox" name="forget_credential" value="1"> ' . esc_html__( 'Forget the stored credential', 'lataris-pay' ) . '</label>';
		}
		echo '<p class="description">' . esc_html__( 'The cookie (the whole line in the wallet folder\'s .cookie file) changes each time ltr-walletd starts, so a stored copy stops working after a restart.', 'lataris-pay' ) . '</p>';
		echo '</fieldset></td></tr>';

		echo '<tr><th scope="row"><label for="ltrpay-secret">' . esc_html__( 'Webhook secret', 'lataris-pay' ) . '</label></th><td>';
		echo '<input type="password" class="regular-text code" id="ltrpay-secret" name="webhook_secret" value="" autocomplete="new-password" placeholder="' . esc_attr( Settings::webhook_ready() ? __( 'Stored; leave empty to keep it', 'lataris-pay' ) : __( 'Not set', 'lataris-pay' ) ) . '">';
		if ( '' !== $c['webhook_secret'] ) {
			echo ' <label><input type="checkbox" name="forget_secret" value="1"> ' . esc_html__( 'Forget the stored secret', 'lataris-pay' ) . '</label>';
		}
		echo '<p class="description">' . esc_html__( 'Start ltr-walletd with this webhook URL:', 'lataris-pay' ) . ' <code>' . esc_html( Settings::webhook_url() ) . '</code></p>';
		echo '</td></tr>';

		echo '</tbody></table>';
		submit_button( __( 'Save the connection', 'lataris-pay' ) );
		echo '</form>';

		echo '<h2>' . esc_html__( 'Checks', 'lataris-pay' ) . '</h2><p>';
		foreach ( array(
			'lataris_pay_test'         => __( 'Check the connection', 'lataris-pay' ),
			'lataris_pay_fetch_secret' => __( 'Fetch the webhook secret from the wallet service', 'lataris-pay' ),
		) as $action => $label ) {
			echo '<form method="post" action="' . esc_url( admin_url( 'admin-post.php' ) ) . '" style="display:inline-block;margin-right:8px">';
			wp_nonce_field( $action );
			echo '<input type="hidden" name="action" value="' . esc_attr( $action ) . '">';
			submit_button( $label, 'secondary', 'submit', false );
			echo '</form>';
		}
		echo '</p></div>';
	}
}
