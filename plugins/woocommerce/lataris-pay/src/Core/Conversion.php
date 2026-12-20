<?php
/**
 * From an order total in the shop's currency to an exact number of LTR units, in integers only.
 *
 * Two cases, decided by the merchant (there is no price feed):
 * - the shop's currency is LTR: the total is read exactly; more than 8 decimals that are not zeros
 *   is refused, never rounded;
 * - another currency with a fixed rate "1 LTR = R of the shop currency": units = total x 10^8 / R,
 *   rounded UP to the next unit when it does not divide exactly (the shop is never paid less than
 *   the total; the customer pays at most one unit, 0.00000001 LTR, more).
 *
 * The total is the decimal string WooCommerce stores for the order; from there on no float is used:
 * the division is long division over decimal digits with integer remainders.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Exact conversion of shop amounts to LTR units. */
final class Conversion {

	/** Most integer digits of an order total. */
	public const TOTAL_INT_DIGITS = 15;

	/** Most integer digits of a rate (the remainder of the long division then stays below 10^17). */
	public const RATE_INT_DIGITS = 9;

	/** Most decimals of a total or a rate. */
	public const MAX_DECIMALS = 8;

	/**
	 * A non-negative decimal: `[digits, scale]` with the value digits / 10^scale. Accepts `"12"`,
	 * `"12.5"`, `"0.05"`; refuses signs, exponents, spaces, grouping, a bare point and more digits
	 * than allowed. Trailing zero decimals beyond the limit are dropped (they change nothing).
	 *
	 * @param string $text       The decimal.
	 * @param int    $int_digits Most integer digits.
	 * @return array{0:string,1:int}
	 * @throws AmountException When malformed or too long.
	 */
	public static function decimal( string $text, int $int_digits ): array {
		if ( 1 !== preg_match( '/\A([0-9]+)(?:\.([0-9]+))?\z/', $text, $m ) ) {
			throw new AmountException( 'not a plain decimal number' );
		}
		$int  = ltrim( $m[1], '0' );
		$frac = isset( $m[2] ) ? rtrim( $m[2], '0' ) : '';
		if ( strlen( $int ) > $int_digits ) {
			throw new AmountException( 'the number is too large' );
		}
		if ( strlen( $frac ) > self::MAX_DECIMALS ) {
			throw new AmountException( 'more than 8 decimals' );
		}
		$digits = ltrim( $int . $frac, '0' );
		return array( '' === $digits ? '0' : $digits, strlen( $frac ) );
	}

	/**
	 * An order total in LTR (the shop's currency is LTR) as units, exactly.
	 *
	 * @param string $total The order total as a decimal string.
	 * @return int Units.
	 * @throws AmountException When malformed, finer than a unit, or above 21,000,000 LTR.
	 */
	public static function ltr_total_to_units( string $total ): int {
		list( $digits, $scale ) = self::decimal( $total, self::TOTAL_INT_DIGITS );
		$text = $digits . str_repeat( '0', self::MAX_DECIMALS - $scale );
		// 21,000,000 LTR is 16 digits of units: anything longer is out of range before it can overflow.
		$text = ltrim( $text, '0' );
		if ( strlen( $text ) > 16 ) {
			throw new AmountException( 'more than 21,000,000 LTR' );
		}
		$units = (int) $text;
		if ( $units > Amount::MAX_MONEY ) {
			throw new AmountException( 'more than 21,000,000 LTR' );
		}
		return $units;
	}

	/**
	 * Check a rate "1 LTR = rate of the shop currency": more than zero, at most 9 integer digits
	 * and 8 decimals. Returns the rate as `[digits, scale]`.
	 *
	 * @param string $rate The rate as a decimal string.
	 * @return array{0:string,1:int}
	 * @throws AmountException When malformed, zero or too large.
	 */
	public static function rate( string $rate ): array {
		$r = self::decimal( $rate, self::RATE_INT_DIGITS );
		if ( '0' === $r[0] ) {
			throw new AmountException( 'the rate must be more than zero' );
		}
		return $r;
	}

	/**
	 * An order total in the shop's currency converted at a fixed rate, rounded up to the unit:
	 * ceil( total x 10^8 / rate ).
	 *
	 * With total = T / 10^a and rate = R / 10^b this is ceil( T x 10^(8 + b - a) / R ), and
	 * 8 + b - a is never negative because a is at most 8. R is below 10^17, so every remainder r
	 * of the long division keeps r x 10 + 9 below PHP_INT_MAX.
	 *
	 * @param string $total The order total as a decimal string.
	 * @param string $rate  The price of 1 LTR in the shop's currency, as a decimal string.
	 * @return int Units.
	 * @throws AmountException When an input is malformed or the result is above 21,000,000 LTR.
	 */
	public static function fiat_total_to_units( string $total, string $rate ): int {
		list( $t_digits, $a ) = self::decimal( $total, self::TOTAL_INT_DIGITS );
		list( $r_digits, $b ) = self::rate( $rate );
		$divisor              = (int) $r_digits;
		$numerator            = $t_digits . str_repeat( '0', self::MAX_DECIMALS + $b - $a );
		$quotient             = 0;
		$remainder            = 0;
		$len                  = strlen( $numerator );
		for ( $i = 0; $i < $len; $i++ ) {
			$remainder = $remainder * 10 + ( ord( $numerator[ $i ] ) - 48 );
			$digit     = intdiv( $remainder, $divisor );
			$remainder = $remainder % $divisor;
			if ( $quotient > intdiv( Amount::MAX_MONEY - $digit, 10 ) ) {
				throw new AmountException( 'more than 21,000,000 LTR' );
			}
			$quotient = $quotient * 10 + $digit;
		}
		if ( $remainder > 0 ) {
			++$quotient;
		}
		if ( $quotient > Amount::MAX_MONEY ) {
			throw new AmountException( 'more than 21,000,000 LTR' );
		}
		return $quotient;
	}
}
