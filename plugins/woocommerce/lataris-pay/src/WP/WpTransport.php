<?php
/**
 * HTTP to the wallet service through WordPress's HTTP API: no redirects, TLS verified, a short
 * timeout. The wallet service is normally on loopback, which `wp_safe_remote_post` refuses, so the
 * plain function is used; the URL itself is set by an administrator only and checked (WalletUrl).
 *
 * The request never goes through a proxy set in wp-config.php (WP_PROXY_HOST): it carries the wallet
 * credential, which no third machine may see. While the plugin's own request runs, a
 * `pre_http_send_through_proxy` filter answers "direct" for exactly the wallet's URL, and nothing for
 * any other URL; it is removed as soon as the request returns.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\Transport;
use LatarisPay\Core\WalletException;

defined( 'ABSPATH' ) || exit;

/** WordPress transport. */
final class WpTransport implements Transport {

	/** {@inheritDoc} */
	public function post( string $url, array $headers, string $body, int $timeout ): array {
		$direct = static function ( $pre, $uri = '' ) use ( $url ) {
			return $uri === $url ? false : $pre;
		};
		add_filter( 'pre_http_send_through_proxy', $direct, PHP_INT_MAX, 2 );
		try {
			$r = self::send( $url, $headers, $body, $timeout );
		} finally {
			remove_filter( 'pre_http_send_through_proxy', $direct, PHP_INT_MAX );
		}
		if ( is_wp_error( $r ) ) {
			// The error code and message name the failure (connection refused, timeout); they hold no credential.
			throw new WalletException( WalletException::UNREACHABLE, 'the wallet service could not be reached: ' . $r->get_error_code() . ' ' . $r->get_error_message() );
		}
		return array(
			'status' => (int) wp_remote_retrieve_response_code( $r ),
			'body'   => (string) wp_remote_retrieve_body( $r ),
		);
	}

	/**
	 * The request itself.
	 *
	 * @param string               $url     Wallet URL.
	 * @param array<string,string> $headers Headers.
	 * @param string               $body    Body.
	 * @param int                  $timeout Seconds.
	 * @return array|\WP_Error
	 */
	private static function send( string $url, array $headers, string $body, int $timeout ) {
		return wp_remote_post(
			$url,
			array(
				'headers'     => $headers,
				'body'        => $body,
				'timeout'     => $timeout,
				'redirection' => 0,
				'sslverify'   => true,
				'user-agent'  => 'lataris-pay/' . LATARIS_PAY_VERSION,
				'data_format' => 'body',
			)
		);
	}
}
