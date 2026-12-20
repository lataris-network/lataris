<?php
/**
 * Lataris addresses (SPEC [ADDR-1], Bech32m per BIP350), checked in full: checksum and its
 * variant, case, prefix, version, program length and padding, with the same rules as
 * `parseAddress` in packages/sdk/src/address.ts.
 *
 * A shop's invoice addresses are receive addresses: version 1 (one key, P2PQH) or, for a multisig
 * shop wallet, version 2 (P2PQMS). Every other version is refused here.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Bech32m address checks. */
final class Address {

	private const CHARSET   = 'qpzry9x8gf2tvdw0s3jn54khce6mua7l';
	private const GENERATOR = array( 0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3 );
	private const BECH32    = 1;
	private const BECH32M   = 0x2bc830a3;

	/** Address prefixes by network name (the wallet service's names: main, devnet, regtest). */
	public const HRP = array(
		'main'    => 'lt',
		'devnet'  => 'tlt',
		'regtest' => 'rlt',
	);

	/** The versions a shop's invoice address can have. */
	public const VERSIONS = array( 1, 2 );

	/**
	 * The canonical (lowercase) address when `$text` is a valid version 1 or 2 address for
	 * `$network`; throws otherwise. Upper case (as QR codes carry it) is accepted, mixed case is not.
	 *
	 * @param string $text    The address.
	 * @param string $network main, devnet or regtest.
	 * @return string
	 * @throws AddressException When it is not such an address.
	 */
	public static function parse( string $text, string $network ): string {
		if ( ! isset( self::HRP[ $network ] ) ) {
			throw new AddressException( 'unknown network' );
		}
		$len = strlen( $text );
		if ( 0 === $len || $len > 90 ) {
			throw new AddressException( 'not an address (length)' );
		}
		for ( $i = 0; $i < $len; $i++ ) {
			$c = ord( $text[ $i ] );
			if ( $c < 33 || $c > 126 ) {
				throw new AddressException( 'an address holds only letters and digits' );
			}
		}
		$lower = strtolower( $text );
		if ( $text !== $lower && strtoupper( $text ) !== $text ) {
			throw new AddressException( 'mixed case' );
		}
		$sep = strrpos( $lower, '1' );
		if ( false === $sep || $sep < 1 || $len - $sep - 1 < 6 ) {
			throw new AddressException( 'not a bech32m address' );
		}
		$hrp  = substr( $lower, 0, $sep );
		$data = array();
		for ( $i = $sep + 1; $i < $len; $i++ ) {
			$v = strpos( self::CHARSET, $lower[ $i ] );
			if ( false === $v ) {
				throw new AddressException( 'a character not used in addresses' );
			}
			$data[] = $v;
		}
		$pm = self::polymod( array_merge( self::hrp_expand( $hrp ), $data ) );
		if ( self::BECH32 === $pm ) {
			throw new AddressException( 'a plain Bech32 checksum; Lataris addresses use Bech32m' );
		}
		if ( self::BECH32M !== $pm ) {
			throw new AddressException( 'wrong checksum' );
		}
		$payload = array_slice( $data, 0, -6 );
		if ( array() === $payload || ! in_array( $payload[0], self::VERSIONS, true ) ) {
			throw new AddressException( 'not a receive address version' );
		}
		$program = self::to_eight( array_slice( $payload, 1 ) );
		if ( null === $program ) {
			throw new AddressException( 'invalid padding' );
		}
		if ( 32 !== count( $program ) ) {
			throw new AddressException( 'the program must be 32 bytes' );
		}
		if ( self::HRP[ $network ] !== $hrp ) {
			throw new AddressException( 'an address of another network' );
		}
		return $lower;
	}

	/**
	 * True when `$text` is a valid invoice address for `$network`.
	 *
	 * @param string $text    The address.
	 * @param string $network main, devnet or regtest.
	 */
	public static function is_valid( string $text, string $network ): bool {
		try {
			self::parse( $text, $network );
			return true;
		} catch ( AddressException $e ) {
			return false;
		}
	}

	/**
	 * BIP173 checksum polynomial.
	 *
	 * @param int[] $values 5-bit values.
	 */
	private static function polymod( array $values ): int {
		$chk = 1;
		foreach ( $values as $v ) {
			$top = $chk >> 25;
			$chk = ( ( $chk & 0x1ffffff ) << 5 ) ^ $v;
			for ( $i = 0; $i < 5; $i++ ) {
				if ( ( $top >> $i ) & 1 ) {
					$chk ^= self::GENERATOR[ $i ];
				}
			}
		}
		return $chk;
	}

	/**
	 * The prefix as checksum input.
	 *
	 * @param string $hrp Human-readable part.
	 * @return int[]
	 */
	private static function hrp_expand( string $hrp ): array {
		$hi = array();
		$lo = array();
		$n  = strlen( $hrp );
		for ( $i = 0; $i < $n; $i++ ) {
			$c    = ord( $hrp[ $i ] );
			$hi[] = $c >> 5;
			$lo[] = $c & 31;
		}
		return array_merge( $hi, array( 0 ), $lo );
	}

	/**
	 * 5-bit groups to bytes; null when the padding is longer than 4 bits or not zero.
	 *
	 * @param int[] $groups 5-bit groups.
	 * @return int[]|null
	 */
	private static function to_eight( array $groups ): ?array {
		$out  = array();
		$acc  = 0;
		$bits = 0;
		foreach ( $groups as $g ) {
			$acc   = ( ( $acc << 5 ) | $g ) & 0x1fff;
			$bits += 5;
			while ( $bits >= 8 ) {
				$bits -= 8;
				$out[] = ( $acc >> $bits ) & 0xff;
			}
		}
		if ( $bits >= 5 || ( ( $acc << ( 8 - $bits ) ) & 0xff ) !== 0 ) {
			return null;
		}
		return $out;
	}
}
