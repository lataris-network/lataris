<?php
/**
 * QR codes (ISO/IEC 18004), made here so no outside service ever sees a payment link: byte mode,
 * error correction level M, versions 1 to 40, the mask with the lowest penalty. Drawn as one SVG
 * path of dark squares on a white field with a four-module quiet zone.
 *
 * The construction follows the standard step by step (and Project Nayuki's reference
 * implementation of it): data bits, Reed-Solomon error correction over GF(256) with polynomial
 * 0x11D, interleaving, function patterns, zigzag placement, masking, format and version bits.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** A QR code encoder. */
final class QrCode {

	/** Error correction codewords per block at level M, by version (index 0 unused). */
	private const ECC_PER_BLOCK = array( -1, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28 );

	/** Error correction blocks at level M, by version (index 0 unused). */
	private const BLOCKS = array( -1, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49 );

	/** Level M's two format bits. */
	private const ECL_M_BITS = 0;

	/**
	 * Modules: [row][column], true for dark.
	 *
	 * @var bool[][]
	 */
	private $modules = array();

	/**
	 * Function modules (not data): [row][column].
	 *
	 * @var bool[][]
	 */
	private $is_function = array();

	/**
	 * Side length in modules.
	 *
	 * @var int
	 */
	private $size = 0;

	/**
	 * Version, 1 to 40.
	 *
	 * @var int
	 */
	private $version = 1;

	/**
	 * The matrix for `$data` (bytes), or null when it does not fit in a version 40 code.
	 *
	 * @param string   $data Bytes to encode.
	 * @param int|null $mask Force a mask (0 to 7); null picks the best (tests force one).
	 * @return bool[][]|null [row][column], true for dark.
	 */
	public static function matrix( string $data, ?int $mask = null ): ?array {
		$len = strlen( $data );
		for ( $ver = 1; $ver <= 40; $ver++ ) {
			$count_bits = $ver < 10 ? 8 : 16;
			$needed     = 4 + $count_bits + 8 * $len;
			if ( $needed <= self::data_codewords( $ver ) * 8 && $len < ( 1 << $count_bits ) ) {
				$qr = new self();
				$qr->build( $ver, $data, $mask );
				return $qr->modules;
			}
		}
		return null;
	}

	/**
	 * An SVG image of the code, or null when the text is too long for a QR code.
	 *
	 * @param string $data  Bytes to encode (a `lataris:` link).
	 * @param string $label Accessible name (plain text; escaped here).
	 * @return string|null
	 */
	public static function svg( string $data, string $label ): ?string {
		$m = self::matrix( $data );
		if ( null === $m ) {
			return null;
		}
		$border = 4;
		$n      = count( $m );
		$dim    = $n + 2 * $border;
		$path   = '';
		foreach ( $m as $y => $row ) {
			foreach ( $row as $x => $dark ) {
				if ( $dark ) {
					$path .= 'M' . ( $x + $border ) . ' ' . ( $y + $border ) . 'h1v1h-1z';
				}
			}
		}
		$label = htmlspecialchars( $label, ENT_QUOTES | ENT_XML1, 'UTF-8' );
		return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ' . $dim . ' ' . $dim . '" role="img" aria-label="' . $label . '" shape-rendering="crispEdges">'
			. '<rect width="' . $dim . '" height="' . $dim . '" fill="#ffffff"/>'
			. '<path d="' . $path . '" fill="#000000"/></svg>';
	}

	/**
	 * Data codewords (bytes) a version holds at level M.
	 *
	 * @param int $ver Version.
	 */
	public static function data_codewords( int $ver ): int {
		return intdiv( self::raw_data_modules( $ver ), 8 ) - self::ECC_PER_BLOCK[ $ver ] * self::BLOCKS[ $ver ];
	}

	/**
	 * Modules available for data and error correction (after the function patterns).
	 *
	 * @param int $ver Version.
	 */
	public static function raw_data_modules( int $ver ): int {
		$result = ( 16 * $ver + 128 ) * $ver + 64;
		if ( $ver >= 2 ) {
			$num     = intdiv( $ver, 7 ) + 2;
			$result -= ( 25 * $num - 10 ) * $num - 55;
			if ( $ver >= 7 ) {
				$result -= 36;
			}
		}
		return $result;
	}

	/**
	 * Centre positions of the alignment patterns.
	 *
	 * @param int $ver Version.
	 * @return int[]
	 */
	public static function alignment_positions( int $ver ): array {
		if ( 1 === $ver ) {
			return array();
		}
		$num    = intdiv( $ver, 7 ) + 2;
		$size   = $ver * 4 + 17;
		$step   = intdiv( $ver * 8 + $num * 3 + 5, $num * 4 - 4 ) * 2;
		$result = array( 6 );
		for ( $pos = $size - 7; count( $result ) < $num; $pos -= $step ) {
			array_splice( $result, 1, 0, array( $pos ) );
		}
		return $result;
	}

	/**
	 * The 15 format bits for level M and `$mask`.
	 *
	 * @param int $mask Mask, 0 to 7.
	 */
	public static function format_bits( int $mask ): int {
		$data = ( self::ECL_M_BITS << 3 ) | $mask;
		$rem  = $data;
		for ( $i = 0; $i < 10; $i++ ) {
			$rem = ( $rem << 1 ) ^ ( ( $rem >> 9 ) * 0x537 );
		}
		return ( ( $data << 10 ) | ( $rem & 0x3ff ) ) ^ 0x5412;
	}

	/**
	 * The 18 version bits (versions 7 and up).
	 *
	 * @param int $ver Version.
	 */
	public static function version_bits( int $ver ): int {
		$rem = $ver;
		for ( $i = 0; $i < 12; $i++ ) {
			$rem = ( $rem << 1 ) ^ ( ( $rem >> 11 ) * 0x1f25 );
		}
		return ( $ver << 12 ) | ( $rem & 0xfff );
	}

	/**
	 * Reed-Solomon error correction codewords of `$data` with `$degree` codewords.
	 *
	 * @param int[] $data   Data codewords.
	 * @param int   $degree Error correction codewords.
	 * @return int[]
	 */
	public static function reed_solomon( array $data, int $degree ): array {
		$divisor                = array_fill( 0, $degree, 0 );
		$divisor[ $degree - 1 ] = 1;
		$root                   = 1;
		for ( $i = 0; $i < $degree; $i++ ) {
			for ( $j = 0; $j < $degree; $j++ ) {
				$divisor[ $j ] = self::gf_mul( $divisor[ $j ], $root );
				if ( $j + 1 < $degree ) {
					$divisor[ $j ] ^= $divisor[ $j + 1 ];
				}
			}
			$root = self::gf_mul( $root, 0x02 );
		}
		$result = array_fill( 0, $degree, 0 );
		foreach ( $data as $b ) {
			$factor = $b ^ array_shift( $result );
			$result[] = 0;
			for ( $i = 0; $i < $degree; $i++ ) {
				$result[ $i ] ^= self::gf_mul( $divisor[ $i ], $factor );
			}
		}
		return $result;
	}

	/**
	 * Product in GF(2^8) modulo x^8 + x^4 + x^3 + x^2 + 1.
	 *
	 * @param int $x Factor.
	 * @param int $y Factor.
	 */
	public static function gf_mul( int $x, int $y ): int {
		$z = 0;
		for ( $i = 7; $i >= 0; $i-- ) {
			$z  = ( ( $z << 1 ) ^ ( ( $z >> 7 ) * 0x11d ) ) & 0xff;
			$z ^= ( ( $y >> $i ) & 1 ) * $x;
		}
		return $z;
	}

	/**
	 * The data codewords of a version: mode, count, bytes, terminator, padding.
	 *
	 * @param int    $ver  Version.
	 * @param string $data Bytes.
	 * @return int[]
	 */
	public static function data_bytes( int $ver, string $data ): array {
		$bits = array();
		$put  = static function ( int $value, int $n ) use ( &$bits ): void {
			for ( $i = $n - 1; $i >= 0; $i-- ) {
				$bits[] = ( $value >> $i ) & 1;
			}
		};
		$put( 0x4, 4 );
		$put( strlen( $data ), $ver < 10 ? 8 : 16 );
		$len = strlen( $data );
		for ( $i = 0; $i < $len; $i++ ) {
			$put( ord( $data[ $i ] ), 8 );
		}
		$capacity = self::data_codewords( $ver ) * 8;
		$put( 0, min( 4, $capacity - count( $bits ) ) );
		$put( 0, ( 8 - count( $bits ) % 8 ) % 8 );
		$bytes = array();
		$count = count( $bits );
		for ( $i = 0; $i < $count; $i += 8 ) {
			$b = 0;
			for ( $j = 0; $j < 8; $j++ ) {
				$b = ( $b << 1 ) | $bits[ $i + $j ];
			}
			$bytes[] = $b;
		}
		for ( $pad = 0xec; count( $bytes ) < self::data_codewords( $ver ); $pad ^= 0xec ^ 0x11 ) {
			$bytes[] = $pad;
		}
		return $bytes;
	}

	/**
	 * The final codeword sequence: the data split into blocks, error correction added to each,
	 * then interleaved.
	 *
	 * @param int   $ver  Version.
	 * @param int[] $data Data codewords.
	 * @return int[]
	 */
	public static function interleave( int $ver, array $data ): array {
		$num_blocks  = self::BLOCKS[ $ver ];
		$ecc_len     = self::ECC_PER_BLOCK[ $ver ];
		$raw         = intdiv( self::raw_data_modules( $ver ), 8 );
		$num_short   = $num_blocks - $raw % $num_blocks;
		$short_len   = intdiv( $raw, $num_blocks );
		$blocks      = array();
		$k           = 0;
		for ( $i = 0; $i < $num_blocks; $i++ ) {
			$dat = array_slice( $data, $k, $short_len - $ecc_len + ( $i < $num_short ? 0 : 1 ) );
			$k  += count( $dat );
			$ecc = self::reed_solomon( $dat, $ecc_len );
			if ( $i < $num_short ) {
				$dat[] = 0;
			}
			$blocks[] = array_merge( $dat, $ecc );
		}
		$result = array();
		$width  = count( $blocks[0] );
		for ( $i = 0; $i < $width; $i++ ) {
			foreach ( $blocks as $j => $block ) {
				if ( $i !== $short_len - $ecc_len || $j >= $num_short ) {
					$result[] = $block[ $i ];
				}
			}
		}
		return $result;
	}

	/**
	 * Whether mask `$mask` inverts the module at column `$x`, row `$y`.
	 *
	 * @param int $mask Mask, 0 to 7.
	 * @param int $x    Column.
	 * @param int $y    Row.
	 */
	public static function mask_bit( int $mask, int $x, int $y ): bool {
		switch ( $mask ) {
			case 0:
				return 0 === ( $x + $y ) % 2;
			case 1:
				return 0 === $y % 2;
			case 2:
				return 0 === $x % 3;
			case 3:
				return 0 === ( $x + $y ) % 3;
			case 4:
				return 0 === ( intdiv( $x, 3 ) + intdiv( $y, 2 ) ) % 2;
			case 5:
				return 0 === $x * $y % 2 + $x * $y % 3;
			case 6:
				return 0 === ( $x * $y % 2 + $x * $y % 3 ) % 2;
			default:
				return 0 === ( ( $x + $y ) % 2 + $x * $y % 3 ) % 2;
		}
	}

	/**
	 * Draw everything for version `$ver`.
	 *
	 * @param int      $ver  Version.
	 * @param string   $data Bytes.
	 * @param int|null $mask Forced mask, or null.
	 */
	private function build( int $ver, string $data, ?int $mask ): void {
		$this->version     = $ver;
		$this->size        = $ver * 4 + 17;
		$row               = array_fill( 0, $this->size, false );
		$this->modules     = array_fill( 0, $this->size, $row );
		$this->is_function = array_fill( 0, $this->size, $row );

		$this->draw_function_patterns();
		$this->draw_codewords( self::interleave( $ver, self::data_bytes( $ver, $data ) ) );

		if ( null === $mask ) {
			$best    = 0;
			$penalty = PHP_INT_MAX;
			for ( $m = 0; $m < 8; $m++ ) {
				$this->apply_mask( $m );
				$this->draw_format( $m );
				$p = $this->penalty();
				if ( $p < $penalty ) {
					$best    = $m;
					$penalty = $p;
				}
				$this->apply_mask( $m );
			}
			$mask = $best;
		}
		$this->apply_mask( $mask );
		$this->draw_format( $mask );
	}

	/**
	 * Set a function module.
	 *
	 * @param int  $x    Column.
	 * @param int  $y    Row.
	 * @param bool $dark Dark.
	 */
	private function set_function( int $x, int $y, bool $dark ): void {
		$this->modules[ $y ][ $x ]     = $dark;
		$this->is_function[ $y ][ $x ] = true;
	}

	/** Timing, finder and alignment patterns, reserved format area, version bits. */
	private function draw_function_patterns(): void {
		for ( $i = 0; $i < $this->size; $i++ ) {
			$this->set_function( 6, $i, 0 === $i % 2 );
			$this->set_function( $i, 6, 0 === $i % 2 );
		}
		$this->draw_finder( 3, 3 );
		$this->draw_finder( $this->size - 4, 3 );
		$this->draw_finder( 3, $this->size - 4 );

		$pos = self::alignment_positions( $this->version );
		$num = count( $pos );
		for ( $i = 0; $i < $num; $i++ ) {
			for ( $j = 0; $j < $num; $j++ ) {
				if ( ( 0 === $i && 0 === $j ) || ( 0 === $i && $num - 1 === $j ) || ( $num - 1 === $i && 0 === $j ) ) {
					continue;
				}
				for ( $dy = -2; $dy <= 2; $dy++ ) {
					for ( $dx = -2; $dx <= 2; $dx++ ) {
						$this->set_function( $pos[ $i ] + $dx, $pos[ $j ] + $dy, 1 !== max( abs( $dx ), abs( $dy ) ) );
					}
				}
			}
		}
		$this->draw_format( 0 );
		if ( $this->version >= 7 ) {
			$bits = self::version_bits( $this->version );
			for ( $i = 0; $i < 18; $i++ ) {
				$dark = 1 === ( ( $bits >> $i ) & 1 );
				$a    = $this->size - 11 + $i % 3;
				$b    = intdiv( $i, 3 );
				$this->set_function( $a, $b, $dark );
				$this->set_function( $b, $a, $dark );
			}
		}
	}

	/**
	 * A finder pattern and its separator, centred at column `$x`, row `$y`.
	 *
	 * @param int $x Column.
	 * @param int $y Row.
	 */
	private function draw_finder( int $x, int $y ): void {
		for ( $dy = -4; $dy <= 4; $dy++ ) {
			for ( $dx = -4; $dx <= 4; $dx++ ) {
				$xx = $x + $dx;
				$yy = $y + $dy;
				if ( $xx >= 0 && $xx < $this->size && $yy >= 0 && $yy < $this->size ) {
					$dist = max( abs( $dx ), abs( $dy ) );
					$this->set_function( $xx, $yy, 2 !== $dist && 4 !== $dist );
				}
			}
		}
	}

	/**
	 * Both copies of the format bits, and the dark module.
	 *
	 * @param int $mask Mask.
	 */
	private function draw_format( int $mask ): void {
		$bits = self::format_bits( $mask );
		$bit  = static function ( int $i ) use ( $bits ): bool {
			return 1 === ( ( $bits >> $i ) & 1 );
		};
		for ( $i = 0; $i <= 5; $i++ ) {
			$this->set_function( 8, $i, $bit( $i ) );
		}
		$this->set_function( 8, 7, $bit( 6 ) );
		$this->set_function( 8, 8, $bit( 7 ) );
		$this->set_function( 7, 8, $bit( 8 ) );
		for ( $i = 9; $i < 15; $i++ ) {
			$this->set_function( 14 - $i, 8, $bit( $i ) );
		}
		for ( $i = 0; $i < 8; $i++ ) {
			$this->set_function( $this->size - 1 - $i, 8, $bit( $i ) );
		}
		for ( $i = 8; $i < 15; $i++ ) {
			$this->set_function( 8, $this->size - 15 + $i, $bit( $i ) );
		}
		$this->set_function( 8, $this->size - 8, true );
	}

	/**
	 * Place the codewords in the zigzag order, two columns at a time from the right.
	 *
	 * @param int[] $codewords Codewords.
	 */
	private function draw_codewords( array $codewords ): void {
		$total = count( $codewords ) * 8;
		$i     = 0;
		for ( $right = $this->size - 1; $right >= 1; $right -= 2 ) {
			if ( 6 === $right ) {
				$right = 5;
			}
			for ( $vert = 0; $vert < $this->size; $vert++ ) {
				for ( $j = 0; $j < 2; $j++ ) {
					$x      = $right - $j;
					$upward = 0 === ( ( $right + 1 ) & 2 );
					$y      = $upward ? $this->size - 1 - $vert : $vert;
					if ( ! $this->is_function[ $y ][ $x ] && $i < $total ) {
						$this->modules[ $y ][ $x ] = 1 === ( ( $codewords[ $i >> 3 ] >> ( 7 - ( $i & 7 ) ) ) & 1 );
						++$i;
					}
				}
			}
		}
	}

	/**
	 * XOR the data modules with mask `$mask` (applying it twice undoes it).
	 *
	 * @param int $mask Mask.
	 */
	private function apply_mask( int $mask ): void {
		for ( $y = 0; $y < $this->size; $y++ ) {
			for ( $x = 0; $x < $this->size; $x++ ) {
				if ( ! $this->is_function[ $y ][ $x ] && self::mask_bit( $mask, $x, $y ) ) {
					$this->modules[ $y ][ $x ] = ! $this->modules[ $y ][ $x ];
				}
			}
		}
	}

	/** The standard's penalty score (runs, 2x2 blocks, finder-like patterns, balance). */
	private function penalty(): int {
		$n      = $this->size;
		$m      = $this->modules;
		$result = 0;
		$lines  = array();
		for ( $y = 0; $y < $n; $y++ ) {
			$lines[] = $m[ $y ];
			$col     = array();
			for ( $x = 0; $x < $n; $x++ ) {
				$col[] = $m[ $x ][ $y ];
			}
			$lines[] = $col;
		}
		foreach ( $lines as $line ) {
			$run = 1;
			for ( $i = 1; $i <= $n; $i++ ) {
				if ( $i < $n && $line[ $i ] === $line[ $i - 1 ] ) {
					++$run;
					continue;
				}
				if ( $run >= 5 ) {
					$result += 3 + $run - 5;
				}
				$run = 1;
			}
			$s = '';
			foreach ( $line as $dark ) {
				$s .= $dark ? '1' : '0';
			}
			$result += 40 * ( substr_count( $s, '10111010000' ) + substr_count( $s, '00001011101' ) );
		}
		$dark = 0;
		for ( $y = 0; $y < $n; $y++ ) {
			for ( $x = 0; $x < $n; $x++ ) {
				if ( $m[ $y ][ $x ] ) {
					++$dark;
				}
				if ( $x < $n - 1 && $y < $n - 1 && $m[ $y ][ $x ] === $m[ $y ][ $x + 1 ] && $m[ $y ][ $x ] === $m[ $y + 1 ][ $x ] && $m[ $y ][ $x ] === $m[ $y + 1 ][ $x + 1 ] ) {
					$result += 3;
				}
			}
		}
		$total   = $n * $n;
		$k       = intdiv( abs( $dark * 20 - $total * 10 ) + $total - 1, $total ) - 1;
		$result += max( 0, $k ) * 10;
		return $result;
	}
}
