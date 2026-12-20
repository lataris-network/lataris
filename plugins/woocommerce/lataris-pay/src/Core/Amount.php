<?php
/**
 * Exact LTR amounts. An amount is an integer number of units (100,000,000 per LTR); nothing here
 * passes through a floating-point number. The decimal syntax is the wallet service's own
 * (`Amount::from_str` in crates/ltr-primitives, `parseLtr` in packages/sdk): 1 to 9 integer digits,
 * then optionally a point and 1 to 8 decimals; no sign, exponent, grouping or spaces.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Integer arithmetic on LTR amounts. */
final class Amount {

	/** Units in one LTR. */
	public const UNITS_PER_LTR = 100000000;

	/** The most that can ever exist: 21,000,000 LTR, in units. */
	public const MAX_MONEY = 2100000000000000;

	/** The smallest output relayed ([POL-3]) and the smallest amount an invoice may ask for. */
	public const DUST_LIMIT = 5000;

	/**
	 * `"1.5"` to `150000000`. Throws for anything the wallet service would refuse: more than 8
	 * decimals, more than 21,000,000 LTR, a sign, an exponent, a bare point, separators or spaces.
	 * Zero is accepted here; invoices refuse it separately.
	 *
	 * @param string $text A decimal of LTR.
	 * @return int Units.
	 * @throws AmountException When the text is not an exact amount of LTR.
	 */
	public static function parse( string $text ): int {
		if ( 1 !== preg_match( '/\A([0-9]{1,9})(?:\.([0-9]{1,8}))?\z/', $text, $m ) ) {
			throw new AmountException( 'not a decimal number of LTR with at most 8 decimals' );
		}
		$whole = (int) $m[1];
		$frac  = isset( $m[2] ) ? (int) str_pad( $m[2], 8, '0' ) : 0;
		$units = $whole * self::UNITS_PER_LTR + $frac;
		if ( $units > self::MAX_MONEY ) {
			throw new AmountException( 'more than 21,000,000 LTR' );
		}
		return $units;
	}

	/**
	 * Units as the shortest decimal of LTR: `150000000` to `"1.5"`, `1` to `"0.00000001"`, `0` to `"0"`.
	 * The form payment links and the wallet API's parameters use.
	 *
	 * @param int $units Units, 0 to MAX_MONEY.
	 * @return string
	 * @throws AmountException When the units are out of range.
	 */
	public static function format( int $units ): string {
		self::check( $units );
		$whole = intdiv( $units, self::UNITS_PER_LTR );
		$frac  = rtrim( str_pad( (string) ( $units % self::UNITS_PER_LTR ), 8, '0', STR_PAD_LEFT ), '0' );
		return '' === $frac ? (string) $whole : $whole . '.' . $frac;
	}

	/**
	 * Units with all 8 decimals, as the wallet service's results show them: `150000000` to `"1.50000000"`.
	 *
	 * @param int $units Units, 0 to MAX_MONEY.
	 * @return string
	 * @throws AmountException When the units are out of range.
	 */
	public static function format_fixed( int $units ): string {
		self::check( $units );
		return intdiv( $units, self::UNITS_PER_LTR ) . '.' . str_pad( (string) ( $units % self::UNITS_PER_LTR ), 8, '0', STR_PAD_LEFT );
	}

	/**
	 * Refuse units outside 0 to MAX_MONEY.
	 *
	 * @param int $units Units.
	 * @throws AmountException When out of range.
	 */
	public static function check( int $units ): void {
		if ( $units < 0 || $units > self::MAX_MONEY ) {
			throw new AmountException( 'an amount must be between 0 and 21,000,000 LTR' );
		}
	}
}
