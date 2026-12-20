<?php
/**
 * A small QR decoder for the tests, written apart from the encoder: it reads the format bits by
 * nearest valid codeword, rebuilds the function-module map itself, unmasks, reads the zigzag,
 * de-interleaves, checks every block's Reed-Solomon syndromes (evaluating the received polynomial
 * at the generator's roots, a different computation from the encoder's division), and reads the
 * byte-mode segment. Level M only, as the plugin makes.
 *
 * @package LatarisPay
 */

/** Decoder. */
final class QrDecoder {

	/** Blocks and EC codewords per block at level M (ISO/IEC 18004 table 9), by version. */
	private const M = array(
		1 => array( 1, 10 ), 2 => array( 1, 16 ), 3 => array( 1, 26 ), 4 => array( 2, 18 ), 5 => array( 2, 24 ),
		6 => array( 4, 16 ), 7 => array( 4, 18 ), 8 => array( 4, 22 ), 9 => array( 5, 22 ), 10 => array( 5, 26 ),
		11 => array( 5, 30 ), 12 => array( 8, 22 ), 13 => array( 9, 22 ), 14 => array( 9, 24 ), 15 => array( 10, 24 ),
		16 => array( 10, 28 ), 17 => array( 11, 28 ), 18 => array( 13, 26 ), 19 => array( 14, 26 ), 20 => array( 16, 26 ),
	);

	/**
	 * Decode a matrix ([row][col], true dark) to its bytes; throws on any inconsistency.
	 *
	 * @param bool[][] $m Matrix.
	 * @return array{data:string,version:int,mask:int}
	 */
	public static function decode( array $m ): array {
		$size = count( $m );
		if ( ( $size - 17 ) % 4 !== 0 ) {
			throw new RuntimeException( 'bad size' );
		}
		$ver = intdiv( $size - 17, 4 );
		if ( ! isset( self::M[ $ver ] ) ) {
			throw new RuntimeException( 'version not covered by the test decoder' );
		}
		// Format bits, first copy, bit 14 first: around the top-left finder.
		$coords = array();
		for ( $i = 0; $i <= 5; $i++ ) {
			$coords[] = array( 8, $i );
		}
		$coords[] = array( 8, 7 );
		$coords[] = array( 8, 8 );
		$coords[] = array( 7, 8 );
		for ( $i = 9; $i < 15; $i++ ) {
			$coords[] = array( 14 - $i, 8 );
		}
		$read = 0;
		foreach ( $coords as $i => list( $x, $y ) ) {
			if ( $m[ $y ][ $x ] ) {
				$read |= 1 << $i;
			}
		}
		// The 32 valid format codewords, by BCH(15,5) with generator 10100110111 and mask 101010000010010.
		$best = null;
		for ( $d = 0; $d < 32; $d++ ) {
			$v = $d << 10;
			for ( $b = 14; $b >= 10; $b-- ) {
				if ( ( $v >> $b ) & 1 ) {
					$v ^= 0x537 << ( $b - 10 );
				}
			}
			$code = ( ( $d << 10 ) | $v ) ^ 0x5412;
			$dist = substr_count( decbin( $code ^ $read ), '1' );
			if ( null === $best || $dist < $best[0] ) {
				$best = array( $dist, $d );
			}
		}
		if ( 0 !== $best[0] ) {
			throw new RuntimeException( 'format bits damaged' );
		}
		if ( ( $best[1] >> 3 ) !== 0 ) {
			throw new RuntimeException( 'not level M' );
		}
		$mask = $best[1] & 7;

		$func = self::function_map( $ver, $size );
		$bits = array();
		$up   = true;
		for ( $right = $size - 1; $right >= 1; $right -= 2 ) {
			if ( 6 === $right ) {
				$right = 5;
			}
			for ( $k = 0; $k < $size; $k++ ) {
				$y = $up ? $size - 1 - $k : $k;
				for ( $j = 0; $j < 2; $j++ ) {
					$x = $right - $j;
					if ( ! $func[ $y ][ $x ] ) {
						$bits[] = ( $m[ $y ][ $x ] xor self::mask( $mask, $y, $x ) ) ? 1 : 0;
					}
				}
			}
			$up = ! $up;
		}
		$codewords = array();
		for ( $i = 0; $i + 8 <= count( $bits ); $i += 8 ) {
			$b = 0;
			for ( $j = 0; $j < 8; $j++ ) {
				$b = ( $b << 1 ) | $bits[ $i + $j ];
			}
			$codewords[] = $b;
		}
		list( $nblocks, $ecc ) = self::M[ $ver ];
		$total                 = count( $codewords );
		$data_total            = $total - $nblocks * $ecc;
		$short_data            = intdiv( $data_total, $nblocks );
		$long_count            = $data_total % $nblocks;
		$lens                  = array();
		for ( $b = 0; $b < $nblocks; $b++ ) {
			$lens[] = $short_data + ( $b >= $nblocks - $long_count ? 1 : 0 );
		}
		$blocks = array_fill( 0, $nblocks, array() );
		$p      = 0;
		for ( $i = 0; $i < $short_data + 1; $i++ ) {
			for ( $b = 0; $b < $nblocks; $b++ ) {
				if ( $i < $lens[ $b ] ) {
					$blocks[ $b ][] = $codewords[ $p++ ];
				}
			}
		}
		for ( $i = 0; $i < $ecc; $i++ ) {
			for ( $b = 0; $b < $nblocks; $b++ ) {
				$blocks[ $b ][] = $codewords[ $p++ ];
			}
		}
		$data = array();
		foreach ( $blocks as $b => $block ) {
			for ( $r = 0; $r < $ecc; $r++ ) {
				if ( 0 !== self::eval_poly( $block, self::gf_pow( $r ) ) ) {
					throw new RuntimeException( "block $b fails syndrome $r" );
				}
			}
			$data = array_merge( $data, array_slice( $block, 0, $lens[ $b ] ) );
		}
		$stream = '';
		foreach ( $data as $byte ) {
			$stream .= str_pad( decbin( $byte ), 8, '0', STR_PAD_LEFT );
		}
		if ( '0100' !== substr( $stream, 0, 4 ) ) {
			throw new RuntimeException( 'not byte mode' );
		}
		$cbits = $ver < 10 ? 8 : 16;
		$n     = bindec( substr( $stream, 4, $cbits ) );
		$out   = '';
		for ( $i = 0; $i < $n; $i++ ) {
			$out .= chr( bindec( substr( $stream, 4 + $cbits + 8 * $i, 8 ) ) );
		}
		return array(
			'data'    => $out,
			'version' => $ver,
			'mask'    => $mask,
		);
	}

	/**
	 * Mask condition, written from the standard's table (i = row, j = column).
	 *
	 * @param int $mask Mask.
	 * @param int $i    Row.
	 * @param int $j    Column.
	 */
	private static function mask( int $mask, int $i, int $j ): bool {
		$t = array(
			( $i + $j ) % 2 === 0,
			$i % 2 === 0,
			$j % 3 === 0,
			( $i + $j ) % 3 === 0,
			( intdiv( $i, 2 ) + intdiv( $j, 3 ) ) % 2 === 0,
			( $i * $j ) % 2 + ( $i * $j ) % 3 === 0,
			( ( $i * $j ) % 2 + ( $i * $j ) % 3 ) % 2 === 0,
			( ( $i * $j ) % 3 + ( $i + $j ) % 2 ) % 2 === 0,
		);
		return $t[ $mask ];
	}

	/**
	 * Which modules are not data.
	 *
	 * @param int $ver  Version.
	 * @param int $size Size.
	 * @return bool[][]
	 */
	private static function function_map( int $ver, int $size ): array {
		$f = array_fill( 0, $size, array_fill( 0, $size, false ) );
		// Finders with separators, and the format areas next to them.
		foreach ( array( array( 0, 0 ), array( 0, $size - 8 ), array( $size - 8, 0 ) ) as list( $r0, $c0 ) ) {
			for ( $r = 0; $r < 8; $r++ ) {
				for ( $c = 0; $c < 8; $c++ ) {
					$f[ $r0 + $r ][ $c0 + $c ] = true;
				}
			}
		}
		for ( $i = 0; $i < 9; $i++ ) {
			$f[8][ $i ] = true;
			$f[ $i ][8] = true;
		}
		for ( $i = 0; $i < 8; $i++ ) {
			$f[8][ $size - 1 - $i ] = true;
			$f[ $size - 1 - $i ][8] = true;
		}
		for ( $i = 0; $i < $size; $i++ ) {
			$f[6][ $i ] = true;
			$f[ $i ][6] = true;
		}
		// Alignment patterns: centres from the standard's table, versions 2 to 20.
		$table = array(
			2 => array( 6, 18 ), 3 => array( 6, 22 ), 4 => array( 6, 26 ), 5 => array( 6, 30 ), 6 => array( 6, 34 ),
			7 => array( 6, 22, 38 ), 8 => array( 6, 24, 42 ), 9 => array( 6, 26, 46 ), 10 => array( 6, 28, 50 ),
			11 => array( 6, 30, 54 ), 12 => array( 6, 32, 58 ), 13 => array( 6, 34, 62 ), 14 => array( 6, 26, 46, 66 ),
			15 => array( 6, 26, 48, 70 ), 16 => array( 6, 26, 50, 74 ), 17 => array( 6, 30, 54, 78 ), 18 => array( 6, 30, 56, 82 ),
			19 => array( 6, 30, 58, 86 ), 20 => array( 6, 34, 62, 90 ),
		);
		$centres = $table[ $ver ] ?? array();
		$last    = end( $centres );
		foreach ( $centres as $r ) {
			foreach ( $centres as $c ) {
				if ( ( 6 === $r && 6 === $c ) || ( 6 === $r && $last === $c ) || ( $last === $r && 6 === $c ) ) {
					continue; // The three corners hold the finders.
				}
				for ( $dr = -2; $dr <= 2; $dr++ ) {
					for ( $dc = -2; $dc <= 2; $dc++ ) {
						$f[ $r + $dr ][ $c + $dc ] = true;
					}
				}
			}
		}
		if ( $ver >= 7 ) {
			for ( $a = 0; $a < 6; $a++ ) {
				for ( $b = $size - 11; $b < $size - 8; $b++ ) {
					$f[ $a ][ $b ] = true;
					$f[ $b ][ $a ] = true;
				}
			}
		}
		return $f;
	}

	/**
	 * alpha^e in GF(256), polynomial 0x11D.
	 *
	 * @param int $e Exponent.
	 */
	private static function gf_pow( int $e ): int {
		$x = 1;
		for ( $i = 0; $i < $e; $i++ ) {
			$x <<= 1;
			if ( $x & 0x100 ) {
				$x ^= 0x11d;
			}
		}
		return $x;
	}

	/**
	 * Product in GF(256) by shift and add.
	 *
	 * @param int $a Factor.
	 * @param int $b Factor.
	 */
	private static function gf_mul( int $a, int $b ): int {
		$r = 0;
		while ( $b ) {
			if ( $b & 1 ) {
				$r ^= $a;
			}
			$a <<= 1;
			if ( $a & 0x100 ) {
				$a ^= 0x11d;
			}
			$b >>= 1;
		}
		return $r;
	}

	/**
	 * The codeword polynomial (first codeword = highest power) at `$x` (Horner).
	 *
	 * @param int[] $poly Codewords.
	 * @param int   $x    Point.
	 */
	private static function eval_poly( array $poly, int $x ): int {
		$y = 0;
		foreach ( $poly as $c ) {
			$y = self::gf_mul( $y, $x ) ^ $c;
		}
		return $y;
	}
}
