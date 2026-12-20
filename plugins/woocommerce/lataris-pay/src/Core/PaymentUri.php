<?php
/**
 * Payment links (SPEC [WAL-8]): `lataris:<address>?amount=<LTR>&label=<text>&message=<text>`,
 * read and written with the same steps as `PaymentUri::parse` and its `Display` in
 * crates/ltr-wallet/src/payreq.rs and `parsePaymentUri` / `formatPaymentUri` in packages/sdk.
 * The shared vectors (packages/sdk/vectors/wal8.json) are run against this class.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Payment link parser and writer. */
final class PaymentUri {

	/** The longest link the wallets read, in UTF-8 bytes. */
	public const MAX_LEN = 4096;

	/** The longest label or message, in characters. */
	public const MAX_TEXT_CHARS = 256;

	/** Unicode White_Space, as Rust's `str::trim` removes it. */
	private const WS = '\x{0009}-\x{000D}\x{0020}\x{0085}\x{00A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}';

	/**
	 * What a link asks for: `address` (canonical), and `amount` (units), `label`, `message` when given.
	 *
	 * @param string $text    The link.
	 * @param string $network main, devnet or regtest.
	 * @return array{address:string,amount?:int,label?:string,message?:string}
	 * @throws PaymentUriException When the wallets would refuse it; the code names the reason.
	 */
	public static function parse( string $text, string $network ): array {
		if ( 1 !== preg_match( '//u', $text ) ) {
			throw new PaymentUriException( 'encoding' );
		}
		$s = (string) preg_replace( '/\A[' . self::WS . ']+|[' . self::WS . ']+\z/u', '', $text );
		if ( strlen( $s ) > self::MAX_LEN ) {
			throw new PaymentUriException( 'length' );
		}
		$colon = strpos( $s, ':' );
		if ( false === $colon || 'lataris' !== strtolower( substr( $s, 0, $colon ) ) ) {
			throw new PaymentUriException( 'scheme' );
		}
		$rest = substr( $s, $colon + 1 );
		$q    = strpos( $rest, '?' );
		try {
			$address = Address::parse( false === $q ? $rest : substr( $rest, 0, $q ), $network );
		} catch ( AddressException $e ) {
			throw new PaymentUriException( 'address' );
		}
		$out = array( 'address' => $address );
		if ( false === $q ) {
			return $out;
		}
		$seen = array();
		foreach ( explode( '&', substr( $rest, $q + 1 ) ) as $pair ) {
			$eq = strpos( $pair, '=' );
			if ( false === $eq ) {
				throw new PaymentUriException( 'parameter' );
			}
			$name = substr( $pair, 0, $eq );
			if ( ! in_array( $name, array( 'amount', 'label', 'message' ), true ) ) {
				if ( 0 === strpos( strtolower( $name ), 'req-' ) ) {
					throw new PaymentUriException( 'required' );
				}
				continue;
			}
			if ( isset( $seen[ $name ] ) ) {
				throw new PaymentUriException( 'duplicate' );
			}
			$seen[ $name ] = true;
			$value         = self::percent_decode( substr( $pair, $eq + 1 ) );
			if ( 'amount' === $name ) {
				try {
					$units = Amount::parse( $value );
				} catch ( AmountException $e ) {
					throw new PaymentUriException( 'amount' );
				}
				if ( 0 === $units ) {
					throw new PaymentUriException( 'amount' );
				}
				$out['amount'] = $units;
			} else {
				if ( ! self::text_ok( $value ) ) {
					throw new PaymentUriException( 'text' );
				}
				if ( '' !== $value ) {
					$out[ $name ] = $value;
				}
			}
		}
		return $out;
	}

	/**
	 * The canonical link, exactly as the wallet service writes it: lowercase scheme and address,
	 * then `amount` (shortest decimal), `label` and `message` (percent-encoded), each only when given.
	 *
	 * @param string      $address The address (checked for `$network`).
	 * @param string      $network main, devnet or regtest.
	 * @param int|null    $units   The amount in units, more than zero.
	 * @param string|null $label   Shown to the payer.
	 * @param string|null $message Shown to the payer.
	 * @return string
	 * @throws PaymentUriException When a part is invalid or the link would be too long.
	 */
	public static function format( string $address, string $network, ?int $units = null, ?string $label = null, ?string $message = null ): string {
		try {
			$out = 'lataris:' . Address::parse( $address, $network );
		} catch ( AddressException $e ) {
			throw new PaymentUriException( 'address' );
		}
		$sep = '?';
		if ( null !== $units ) {
			if ( $units <= 0 || $units > Amount::MAX_MONEY ) {
				throw new PaymentUriException( 'amount' );
			}
			$out .= $sep . 'amount=' . Amount::format( $units );
			$sep  = '&';
		}
		foreach ( array(
			'label'   => $label,
			'message' => $message,
		) as $key => $value ) {
			if ( null === $value || '' === $value ) {
				continue;
			}
			if ( ! self::text_ok( $value ) ) {
				throw new PaymentUriException( 'text' );
			}
			$out .= $sep . $key . '=' . rawurlencode( $value );
			$sep  = '&';
		}
		if ( strlen( $out ) > self::MAX_LEN ) {
			throw new PaymentUriException( 'length' );
		}
		return $out;
	}

	/**
	 * A label or message the wallets accept: valid UTF-8, at most 256 characters, no control
	 * characters (Unicode Cc) and no text-direction controls (U+061C, U+200E, U+200F,
	 * U+202A to U+202E, U+2066 to U+2069).
	 *
	 * @param string $text The text.
	 */
	public static function text_ok( string $text ): bool {
		if ( 1 !== preg_match( '//u', $text ) ) {
			return false;
		}
		if ( 1 === preg_match( '/[\x{0000}-\x{001F}\x{007F}-\x{009F}\x{061C}\x{200E}\x{200F}\x{202A}-\x{202E}\x{2066}-\x{2069}]/u', $text ) ) {
			return false;
		}
		return self::char_count( $text ) <= self::MAX_TEXT_CHARS;
	}

	/**
	 * Text made acceptable as a label: the forbidden characters dropped and the rest cut to
	 * `$max` characters. For labels the plugin writes itself (an order number and a shop name).
	 *
	 * @param string $text The text.
	 * @param int    $max  Most characters.
	 */
	public static function clean_text( string $text, int $max = 200 ): string {
		if ( 1 !== preg_match( '//u', $text ) ) {
			return '';
		}
		$text  = (string) preg_replace( '/[\x{0000}-\x{001F}\x{007F}-\x{009F}\x{061C}\x{200E}\x{200F}\x{202A}-\x{202E}\x{2066}-\x{2069}]/u', '', $text );
		$chars = preg_split( '//u', $text, -1, PREG_SPLIT_NO_EMPTY );
		return trim( implode( '', array_slice( false === $chars ? array() : $chars, 0, $max ) ) );
	}

	/**
	 * Characters (code points) in valid UTF-8 text.
	 *
	 * @param string $text The text.
	 */
	private static function char_count( string $text ): int {
		return (int) preg_match_all( '/./us', $text );
	}

	/**
	 * `%XX` escapes decoded into UTF-8 text; `+` stays a plus sign (RFC 3986, not form encoding).
	 *
	 * @param string $raw The encoded value.
	 * @throws PaymentUriException When an escape is malformed or the result is not UTF-8.
	 */
	private static function percent_decode( string $raw ): string {
		$out = '';
		$len = strlen( $raw );
		for ( $i = 0; $i < $len; ) {
			if ( '%' === $raw[ $i ] ) {
				$hex = substr( $raw, $i + 1, 2 );
				if ( 1 !== preg_match( '/\A[0-9A-Fa-f]{2}\z/', $hex ) ) {
					throw new PaymentUriException( 'encoding' );
				}
				$out .= chr( (int) hexdec( $hex ) );
				$i   += 3;
			} else {
				$out .= $raw[ $i ];
				++$i;
			}
		}
		if ( 1 !== preg_match( '//u', $out ) ) {
			throw new PaymentUriException( 'encoding' );
		}
		return $out;
	}
}
