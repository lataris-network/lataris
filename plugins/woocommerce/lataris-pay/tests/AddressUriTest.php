<?php
/**
 * Addresses and payment links against the project's shared vectors (packages/sdk/vectors/wal8.json,
 * transcribed from the Rust tests), so the plugin reads links exactly as the wallets do.
 *
 * @package LatarisPay
 */

use LatarisPay\Core\Address;
use LatarisPay\Core\AddressException;
use LatarisPay\Core\PaymentUri;
use LatarisPay\Core\PaymentUriException;
use LatarisPay\Core\WalletUrl;

/** The shared vectors. */
function wal8(): array {
	static $v = null;
	if ( null === $v ) {
		$v = json_decode( (string) file_get_contents( LATARIS_PAY_REPO . '/packages/sdk/vectors/wal8.json' ), true );
	}
	return is_array( $v ) ? $v : array();
}

test(
	'addresses: the shared valid vectors of versions 1 and 2 are accepted, savings and others refused',
	static function (): void {
		$v = wal8();
		check( isset( $v['address_vectors']['valid'] ), 'vectors present' );
		$accepted = 0;
		foreach ( $v['address_vectors']['valid'] as $a ) {
			if ( in_array( $a['kind'], array( 'p2pqh', 'p2pqms' ), true ) ) {
				same( $a['address'], Address::parse( $a['address'], $a['network'] ), 'valid ' . $a['address'] );
				same( $a['address'], Address::parse( strtoupper( $a['address'] ), $a['network'] ), 'upper case ' . $a['address'] );
				++$accepted;
				foreach ( array( 'main', 'devnet', 'regtest' ) as $other ) {
					if ( $other !== $a['network'] ) {
						check( ! Address::is_valid( $a['address'], $other ), 'another network refused: ' . $a['address'] . ' on ' . $other );
					}
				}
			} else {
				// Savings addresses are never an invoice's receive address.
				check( ! Address::is_valid( $a['address'], $a['network'] ), 'savings address refused: ' . $a['address'] );
			}
		}
		check( $accepted >= 6, 'enough valid vectors' );
		foreach ( $v['address_vectors']['invalid'] as $a ) {
			foreach ( array( 'main', 'devnet', 'regtest' ) as $net ) {
				check( ! Address::is_valid( $a['address'], $net ), 'invalid (' . $a['reason'] . ') on ' . $net . ': ' . $a['address'] );
			}
		}
		foreach ( $v['policy_tree_vectors']['valid'] as $a ) {
			check( ! Address::is_valid( $a['address'], $a['network'] ), 'version 5 refused: ' . $a['address'] );
		}
		throws( AddressException::class, static fn() => Address::parse( 'rlt1abc', 'nonet' ), 'unknown network' );
	}
);

/**
 * A vector link with its placeholders filled.
 *
 * @param string $s Text with {A}, {A_UPPER}, {MAIN}.
 */
function fill( string $s ): string {
	$a = wal8()['addresses'];
	return strtr(
		$s,
		array(
			'{A_UPPER}' => strtoupper( $a['A'] ),
			'{A}'       => $a['A'],
			'{MAIN}'    => $a['MAIN'],
		)
	);
}

test(
	'payment links: every shared vector parses as the wallets parse it, and formats canonically',
	static function (): void {
		$v = wal8();
		foreach ( $v['uris']['valid'] as $case ) {
			$net = $case['network'] ?? $v['network'];
			$uri = fill( $case['uri'] );
			$got = PaymentUri::parse( $uri, $net );
			$req = $case['request'];
			same( fill( $req['address'] ), $got['address'], 'address of ' . $uri );
			same( isset( $req['amount'] ) ? (int) $req['amount'] : null, $got['amount'] ?? null, 'amount of ' . $uri );
			same( $req['label'] ?? null, $got['label'] ?? null, 'label of ' . $uri );
			same( $req['message'] ?? null, $got['message'] ?? null, 'message of ' . $uri );
			same( fill( $case['canonical'] ), PaymentUri::format( $got['address'], $net, $got['amount'] ?? null, $got['label'] ?? null, $got['message'] ?? null ), 'canonical form of ' . $uri );
		}
		foreach ( $v['uris']['invalid'] as $case ) {
			$uri = fill( $case['uri'] );
			$e   = throws( PaymentUriException::class, static fn() => PaymentUri::parse( $uri, $v['network'] ), 'refused: ' . $uri );
			if ( null !== $e ) {
				same( $case['reason'], $e->getMessage(), 'reason for ' . $uri );
			}
		}
		foreach ( $v['text']['valid'] as list( $text, $kept ) ) {
			check( PaymentUri::text_ok( $text ), 'text accepted: ' . json_encode( $text ) );
		}
		foreach ( $v['text']['invalid'] as $text ) {
			check( ! PaymentUri::text_ok( $text ), 'text refused: ' . json_encode( $text ) );
		}
	}
);

test(
	'payment links: lengths and labels at their limits',
	static function (): void {
		$a = wal8()['addresses']['A'];
		check( PaymentUri::text_ok( str_repeat( 'é', 256 ) ), '256 characters accepted' );
		check( ! PaymentUri::text_ok( str_repeat( 'é', 257 ) ), '257 characters refused' );
		check( ! PaymentUri::text_ok( "\xff" ), 'not UTF-8' );
		$long = 'lataris:' . $a . '?x=' . str_repeat( 'a', 4096 );
		$e    = throws( PaymentUriException::class, static fn() => PaymentUri::parse( $long, 'regtest' ), 'longer than 4,096 bytes' );
		same( 'length', $e ? $e->getMessage() : '', 'reason length' );
		throws( PaymentUriException::class, static fn() => PaymentUri::format( $a, 'regtest', 0 ), 'zero amount refused' );
		throws( PaymentUriException::class, static fn() => PaymentUri::format( $a, 'main', 1 ), 'address of another network refused' );
		same( 'Order 12 at Café', PaymentUri::clean_text( "Order 12\u{202E} at Café\n" ), 'labels the plugin writes are cleaned' );
		same( 200, (int) preg_match_all( '/./us', PaymentUri::clean_text( str_repeat( 'ж', 300 ) ) ), 'and cut to 200 characters' );
	}
);

test(
	'wallet URLs: http and https only, no credentials, query or path',
	static function (): void {
		same( 'http://127.0.0.1:47334/', WalletUrl::normalize( 'http://127.0.0.1:47334' ), 'no slash' );
		same( 'http://127.0.0.1:47334/', WalletUrl::normalize( ' HTTP://127.0.0.1:47334/ ' ), 'case and spaces' );
		same( 'https://wallet.lan/', WalletUrl::normalize( 'https://wallet.lan/' ), 'https' );
		same( 'http://[::1]:47334/', WalletUrl::normalize( 'http://[::1]:47334/' ), 'IPv6' );
		foreach ( array( '', 'ftp://127.0.0.1/', 'file:///etc/passwd', 'gopher://x/', 'javascript:alert(1)', '127.0.0.1:47334', 'http://user:pw@127.0.0.1/', 'http://127.0.0.1/?a=1', 'http://127.0.0.1/#x', 'http://127.0.0.1/rpc', 'http://127.0.0.1:0/', 'http://127.0.0.1:70000/', "http://127.0.0.1\n/", 'http://a b/', 'http://127.0.0.1\\@evil/' ) as $bad ) {
			same( null, WalletUrl::normalize( $bad ), 'refused: ' . json_encode( $bad ) );
		}
		same( 'loopback', WalletUrl::where( 'http://127.0.0.1:47334/' ), '127.0.0.1' );
		same( 'loopback', WalletUrl::where( 'http://localhost:47334/' ), 'localhost' );
		same( 'loopback', WalletUrl::where( 'http://[::1]:47334/' ), '::1' );
		same( 'private', WalletUrl::where( 'https://192.168.1.20/' ), 'private' );
		same( 'private', WalletUrl::where( 'https://10.0.0.5/' ), '10/8' );
		same( 'other', WalletUrl::where( 'https://203.0.113.9/' ), 'public' );
		same( 'other', WalletUrl::where( 'https://wallet.example.com/' ), 'a host name' );
	}
);
