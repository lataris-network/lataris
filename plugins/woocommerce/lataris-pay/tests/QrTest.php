<?php
/**
 * QR codes: known answers from the standard and published worked examples, then every code the
 * plugin could make decoded by the separate test decoder.
 *
 * @package LatarisPay
 */

use LatarisPay\Core\PaymentUri;
use LatarisPay\Core\QrCode;

test(
	'QR building blocks match known answers',
	static function (): void {
		// Reed-Solomon: the "HELLO WORLD" 1-M worked example (Thonky's QR tutorial): 16 data
		// codewords give these 10 error correction codewords.
		$data = array( 32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17 );
		same( array( 196, 35, 39, 119, 235, 215, 231, 226, 93, 23 ), QrCode::reed_solomon( $data, 10 ), 'RS for 1-M' );
		// Format information for level M, masks 0 to 7 (ISO/IEC 18004 Annex C table).
		$expect = array( '101010000010010', '101000100100101', '101111001111100', '101101101001011', '100010111111001', '100000011001110', '100111110010111', '100101010100000' );
		foreach ( $expect as $mask => $bits ) {
			same( $bits, str_pad( decbin( QrCode::format_bits( $mask ) ), 15, '0', STR_PAD_LEFT ), 'format bits M/' . $mask );
		}
		// Version information (Annex D): version 7 and version 40.
		same( '000111110010010100', str_pad( decbin( QrCode::version_bits( 7 ) ), 18, '0', STR_PAD_LEFT ), 'version 7' );
		same( '101000110001101001', str_pad( decbin( QrCode::version_bits( 40 ) ), 18, '0', STR_PAD_LEFT ), 'version 40' );
		// Capacities in data codewords at level M (table 7) and alignment centres (Annex E).
		same( array( 16, 28, 44, 64, 86, 108, 124, 154, 182, 216 ), array_map( array( QrCode::class, 'data_codewords' ), range( 1, 10 ) ), 'data codewords 1-M to 10-M' );
		same( 2334, QrCode::data_codewords( 40 ), '40-M' );
		same( array( 6, 22, 38 ), QrCode::alignment_positions( 7 ), 'alignment 7' );
		same( array( 6, 34, 60, 86, 112, 138 ), QrCode::alignment_positions( 32 ), 'alignment 32' );
		same( array( 6, 30, 58, 86, 114, 142, 170 ), QrCode::alignment_positions( 40 ), 'alignment 40' );
		// The data codewords for "HELLO WORLD" in byte mode, version 1-M: 0100, count 11, the bytes, terminator, padding.
		$bytes = QrCode::data_bytes( 1, 'HELLO WORLD' );
		same( 16, count( $bytes ), '16 codewords' );
		same( array( 0x40, 0xB4, 0x84, 0x54, 0xC4, 0xC4, 0xF2, 0x05, 0x74, 0xF5, 0x24, 0xC4, 0x40, 0xEC, 0x11, 0xEC ), $bytes, 'byte-mode data codewords' );
	}
);

test(
	'every payment link the plugin could show decodes back to itself, with every mask',
	static function (): void {
		$addr  = 'rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz';
		$main  = 'lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6';
		$texts = array(
			'',
			'A',
			'HELLO WORLD',
			PaymentUri::format( $main, 'main', 333333334, 'Order 1234 at Shop' ),
			PaymentUri::format( $addr, 'regtest', 1, 'Заказ 99 — магазин «Пример»' ),
			PaymentUri::format( $main, 'main', 2100000000000000, str_repeat( 'x', 200 ) ),
			str_repeat( 'lataris:', 40 ),
		);
		foreach ( $texts as $text ) {
			for ( $mask = 0; $mask < 8; $mask++ ) {
				$m = QrCode::matrix( $text, $mask );
				$d = QrDecoder::decode( $m );
				same( $text, $d['data'], 'mask ' . $mask . ', ' . strlen( $text ) . ' bytes' );
				same( $mask, $d['mask'], 'mask read back' );
			}
			$auto = QrDecoder::decode( QrCode::matrix( $text ) );
			same( $text, $auto['data'], 'chosen mask, ' . strlen( $text ) . ' bytes, version ' . $auto['version'] );
		}
		same( 1, QrDecoder::decode( QrCode::matrix( 'HELLO WORLD' ) )['version'], 'short text in version 1' );
		check( QrDecoder::decode( QrCode::matrix( str_repeat( 'lataris:', 40 ) ) )['version'] >= 10, 'long text in a version with 16-bit counts' );
	}
);

test(
	'version boundaries and the largest code',
	static function (): void {
		// Byte capacity at M is data codewords minus 2 (versions 1-9) or 3 (10 and up) bytes of header.
		for ( $v = 1; $v <= 20; $v++ ) {
			$cap  = QrCode::data_codewords( $v ) - ( $v < 10 ? 2 : 3 );
			$fits = QrDecoder::decode( QrCode::matrix( str_repeat( 'a', $cap ) ) );
			same( $v, $fits['version'], "$cap bytes fill version $v" );
			if ( $v < 20 ) {
				$next = QrDecoder::decode( QrCode::matrix( str_repeat( 'a', $cap + 1 ) ) );
				same( $v + 1, $next['version'], ( $cap + 1 ) . " bytes need version $v + 1" );
			}
		}
		same( 2331, QrCode::data_codewords( 40 ) - 3, 'version 40-M holds 2,331 bytes' );
		check( null !== QrCode::matrix( str_repeat( 'a', 2331 ) ), '2,331 bytes fit' );
		same( null, QrCode::matrix( str_repeat( 'a', 2332 ) ), '2,332 do not' );
		same( null, QrCode::svg( str_repeat( 'a', 2332 ), 'x' ), 'no SVG either' );
	}
);

test(
	'the SVG is self-contained, escaped and scannable (white field, quiet zone)',
	static function (): void {
		$svg = (string) QrCode::svg( 'lataris:rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz?amount=1.5', 'QR code <of> "payment" & link' );
		check( 0 === strpos( $svg, '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ' ), 'an SVG element' );
		check( false !== strpos( $svg, 'aria-label="QR code &lt;of&gt; &quot;payment&quot; &amp; link"' ), 'the label is escaped' );
		check( false === strpos( $svg, 'href' ) && false === strpos( $svg, '<script' ) && false === strpos( $svg, 'http://' . 'x' ), 'no links or scripts' );
		check( false !== strpos( $svg, 'fill="#ffffff"' ), 'white background' );
		$m   = QrCode::matrix( 'lataris:rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz?amount=1.5' );
		$dim = count( $m ) + 8;
		check( false !== strpos( $svg, 'viewBox="0 0 ' . $dim . ' ' . $dim . '"' ), 'four modules of quiet zone on each side' );
	}
);
