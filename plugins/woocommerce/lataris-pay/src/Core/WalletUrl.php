<?php
/**
 * The wallet service's URL, as an administrator sets it: `http` or `https` only, a host, an
 * optional port, no user name or password, no query or fragment, and no path other than `/`
 * (the wallet API answers at `POST /`). The wallet service should be on this machine (loopback)
 * or on a private address reached over TLS; `where()` says which, so the settings can warn.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Wallet URL checks. */
final class WalletUrl {

	/**
	 * The URL in canonical form (`scheme://host[:port]/`), or null when it is not acceptable.
	 *
	 * @param string $text The URL as typed.
	 */
	public static function normalize( string $text ): ?string {
		$text = trim( $text );
		if ( '' === $text || strlen( $text ) > 255 || 1 === preg_match( '/[\s\x00-\x1f\x7f\\\\]/', $text ) ) {
			return null;
		}
		$p = parse_url( $text ); // phpcs:ignore WordPress.WP.AlternativeFunctions.parse_url_parse_url -- runs outside WordPress in the tests.
		if ( ! is_array( $p ) || ! isset( $p['scheme'], $p['host'] ) ) {
			return null;
		}
		$scheme = strtolower( $p['scheme'] );
		if ( 'http' !== $scheme && 'https' !== $scheme ) {
			return null;
		}
		if ( isset( $p['user'] ) || isset( $p['pass'] ) || isset( $p['query'] ) || isset( $p['fragment'] ) ) {
			return null;
		}
		if ( isset( $p['path'] ) && '' !== $p['path'] && '/' !== $p['path'] ) {
			return null;
		}
		$host = strtolower( $p['host'] );
		if ( 1 !== preg_match( '/\A(\[[0-9a-f:.]+\]|[a-z0-9.-]+)\z/', $host ) ) {
			return null;
		}
		$port = '';
		if ( isset( $p['port'] ) ) {
			if ( $p['port'] < 1 || $p['port'] > 65535 ) {
				return null;
			}
			$port = ':' . $p['port'];
		}
		return $scheme . '://' . $host . $port . '/';
	}

	/**
	 * Where the host is: `loopback` (this machine), `private` (a private, link-local or unique
	 * local address), or `other` (a public address or a host name).
	 *
	 * @param string $url A normalized URL.
	 */
	public static function where( string $url ): string {
		$host = (string) parse_url( $url, PHP_URL_HOST ); // phpcs:ignore WordPress.WP.AlternativeFunctions.parse_url_parse_url -- runs outside WordPress in the tests.
		$host = trim( strtolower( $host ), '[]' );
		if ( 'localhost' === $host ) {
			return 'loopback';
		}
		if ( false === filter_var( $host, FILTER_VALIDATE_IP ) ) {
			return 'other';
		}
		if ( '::1' === $host || 0 === strpos( $host, '127.' ) ) {
			return 'loopback';
		}
		if ( false === filter_var( $host, FILTER_VALIDATE_IP, FILTER_FLAG_NO_PRIV_RANGE ) ) {
			return 'private';
		}
		if ( 0 === strpos( $host, '169.254.' ) || 0 === strpos( $host, 'fe80:' ) ) {
			return 'private';
		}
		return 'other';
	}
}
