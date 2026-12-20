<?php
/**
 * Amounts and conversion: integers only, the wallet's decimal syntax, rounding up.
 *
 * @package LatarisPay
 */

use LatarisPay\Core\Amount;
use LatarisPay\Core\AmountException;
use LatarisPay\Core\Conversion;

test(
	'amounts parse exactly as the wallet service reads them',
	static function (): void {
		same( 150000000, Amount::parse( '1.5' ), '1.5' );
		same( 1, Amount::parse( '0.00000001' ), 'one unit' );
		same( 0, Amount::parse( '0' ), 'zero' );
		same( Amount::MAX_MONEY, Amount::parse( '21000000' ), 'the maximum' );
		same( 1234500000, Amount::parse( '12.34500000' ), 'trailing zeros' );
		foreach ( array( '', ' 1', '1 ', '-1', '+1', '1e3', '1.5e0', '.5', '5.', '1,5', '0x10', '0.000000001', '21000000.00000001', '1000000000', '99999999999999999999', '18446744073709551616', '１', "1\n" ) as $bad ) {
			throws( AmountException::class, static fn() => Amount::parse( $bad ), 'refused: ' . json_encode( $bad ) );
		}
	}
);

test(
	'amounts format to the shortest and to fixed decimals (vectors: wal8.json coins_text)',
	static function (): void {
		$v = json_decode( (string) file_get_contents( LATARIS_PAY_REPO . '/packages/sdk/vectors/wal8.json' ), true );
		check( is_array( $v ) && isset( $v['coins_text'] ), 'the shared vectors are readable' );
		foreach ( $v['coins_text'] as list( $units, $text ) ) {
			same( $text, Amount::format( (int) $units ), 'format ' . $units );
			same( (int) $units, Amount::parse( $text ), 'parse ' . $text );
		}
		same( '1.50000000', Amount::format_fixed( 150000000 ), 'fixed' );
		same( '0.00000001', Amount::format_fixed( 1 ), 'fixed unit' );
		throws( AmountException::class, static fn() => Amount::format( -1 ), 'negative' );
		throws( AmountException::class, static fn() => Amount::format( Amount::MAX_MONEY + 1 ), 'above the maximum' );
	}
);

test(
	'a total in LTR is read exactly, never rounded',
	static function (): void {
		same( 1250000000, Conversion::ltr_total_to_units( '12.5' ), '12.5' );
		same( 1250000000, Conversion::ltr_total_to_units( '12.50' ), '12.50' );
		same( 1, Conversion::ltr_total_to_units( '0.00000001' ), 'one unit' );
		same( 1, Conversion::ltr_total_to_units( '0.0000000100' ), 'extra zero decimals change nothing' );
		same( 0, Conversion::ltr_total_to_units( '0' ), 'zero' );
		same( Amount::MAX_MONEY, Conversion::ltr_total_to_units( '21000000.00' ), 'the maximum' );
		throws( AmountException::class, static fn() => Conversion::ltr_total_to_units( '0.000000001' ), 'finer than a unit' );
		throws( AmountException::class, static fn() => Conversion::ltr_total_to_units( '21000000.00000001' ), 'above the maximum' );
		throws( AmountException::class, static fn() => Conversion::ltr_total_to_units( '999999999999999' ), 'far above the maximum' );
		throws( AmountException::class, static fn() => Conversion::ltr_total_to_units( '-1' ), 'negative' );
		throws( AmountException::class, static fn() => Conversion::ltr_total_to_units( '1e2' ), 'exponent' );
		throws( AmountException::class, static fn() => Conversion::ltr_total_to_units( '1,000.00' ), 'grouping' );
	}
);

test(
	'a fixed rate converts with rounding up to the unit, never down',
	static function (): void {
		// 1 LTR = 2 EUR: 10 EUR is exactly 5 LTR.
		same( 500000000, Conversion::fiat_total_to_units( '10.00', '2' ), 'exact' );
		// 1 LTR = 3 EUR: 10 EUR is 3.333333333… LTR, rounded up to 3.33333334.
		same( 333333334, Conversion::fiat_total_to_units( '10', '3' ), 'a third, rounded up' );
		// 1 LTR = 0.25 EUR: 1 EUR is 4 LTR.
		same( 400000000, Conversion::fiat_total_to_units( '1', '0.25' ), 'a rate below one' );
		// 1 LTR = 7 EUR: 0.01 EUR is 0.00142857142… LTR, rounded up.
		same( 142858, Conversion::fiat_total_to_units( '0.01', '7' ), 'a cent, rounded up' );
		// 1 LTR = 123456789.12345678 (the most a rate can be): 1,000 is 0.00000810… LTR.
		same( 811, Conversion::fiat_total_to_units( '1000', '123456789.12345678' ), 'the largest rate' );
		// The smallest rate (0.00000001) and 210,000 of the shop currency: exactly 21,000,000,000,000 LTR is too much.
		throws( AmountException::class, static fn() => Conversion::fiat_total_to_units( '210000', '0.00000001' ), 'more than 21,000,000 LTR' );
		// Exactly the maximum: 21,000,000 LTR at 1 LTR = 1.
		same( Amount::MAX_MONEY, Conversion::fiat_total_to_units( '21000000', '1' ), 'the maximum, exactly' );
		throws( AmountException::class, static fn() => Conversion::fiat_total_to_units( '21000000.00000001', '1' ), "one unit's worth above the maximum" );
		// Every result times the rate covers the total: check a spread of values against exact integer maths.
		foreach ( array( array( '19.99', '0.37' ), array( '0.01', '1234.5678' ), array( '123456.78', '9.87654321' ), array( '5', '5' ), array( '7.77', '0.0003' ) ) as list( $total, $rate ) ) {
			$units = Conversion::fiat_total_to_units( $total, $rate );
			// total and rate as integers over 10^8: T8 = total x 10^8, R8 = rate x 10^8; need units x R8 >= T8 x 10^8.
			$t8 = Conversion::ltr_total_to_units( $total );
			$r8 = Conversion::ltr_total_to_units( $rate );
			check( bc_ge( $units, $r8, $t8 ), "$total at $rate: $units units cover the total" );
			check( ! bc_ge( $units - 1, $r8, $t8 ), "$total at $rate: one unit less would not" );
		}
		foreach ( array( '0', '0.000000001', '-1', '', '1e2', '1000000000' ) as $bad ) {
			throws( AmountException::class, static fn() => Conversion::fiat_total_to_units( '10', $bad ), 'rate refused: ' . json_encode( $bad ) );
		}
		throws( AmountException::class, static fn() => Conversion::fiat_total_to_units( '1000000000000000', '1' ), 'a total with 16 integer digits' );
		throws( AmountException::class, static fn() => Conversion::fiat_total_to_units( '1.000000001', '1' ), 'a total with 9 decimals' );
		same( 100000000, Conversion::fiat_total_to_units( '1.000000000', '1' ), 'zero decimals past 8 are dropped' );
	}
);

test(
	'no floating-point number is used anywhere in the money code',
	static function (): void {
		foreach ( glob( dirname( __DIR__ ) . '/src/Core/*.php' ) as $file ) {
			if ( basename( $file ) === 'QrCode.php' ) {
				continue;
			}
			$tokens = token_get_all( (string) file_get_contents( $file ) );
			foreach ( $tokens as $t ) {
				if ( is_array( $t ) && T_DNUMBER === $t[0] ) {
					check( false, basename( $file ) . ' has a float literal ' . $t[1] . ' on line ' . $t[2] );
				}
				if ( is_array( $t ) && T_STRING === $t[0] && in_array( strtolower( $t[1] ), array( 'floatval', 'round', 'floor', 'ceil', 'number_format', 'fdiv' ), true ) ) {
					check( false, basename( $file ) . ' calls ' . $t[1] . ' on line ' . $t[2] );
				}
				if ( is_array( $t ) && T_DOUBLE_CAST === $t[0] ) {
					check( false, basename( $file ) . ' casts to float on line ' . $t[2] );
				}
			}
		}
		check( true, 'scanned' );
	}
);

/**
 * Whether a x b >= c x 10^8, for non-negative integers, without overflow: compared as decimal
 * strings multiplied digit by digit.
 *
 * @param int $a Factor.
 * @param int $b Factor.
 * @param int $c Right-hand side, to be multiplied by 10^8.
 */
function bc_ge( int $a, int $b, int $c ): bool {
	$left  = str_mul( (string) $a, (string) $b );
	$right = ltrim( $c . '00000000', '0' );
	$left  = ltrim( $left, '0' );
	if ( strlen( $left ) !== strlen( $right ) ) {
		return strlen( $left ) > strlen( $right );
	}
	return strcmp( $left, $right ) >= 0;
}

/**
 * Product of two decimal strings (schoolbook).
 *
 * @param string $x Factor.
 * @param string $y Factor.
 */
function str_mul( string $x, string $y ): string {
	$r = array_fill( 0, strlen( $x ) + strlen( $y ), 0 );
	for ( $i = strlen( $x ) - 1; $i >= 0; $i-- ) {
		for ( $j = strlen( $y ) - 1; $j >= 0; $j-- ) {
			$p              = ( ord( $x[ $i ] ) - 48 ) * ( ord( $y[ $j ] ) - 48 ) + $r[ $i + $j + 1 ];
			$r[ $i + $j + 1 ] = $p % 10;
			$r[ $i + $j ]  += intdiv( $p, 10 );
		}
	}
	return implode( '', $r );
}
