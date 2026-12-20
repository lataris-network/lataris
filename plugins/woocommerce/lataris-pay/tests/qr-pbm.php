<?php
/**
 * Writes QR codes made by the plugin's encoder as PBM pictures, for a check by an outside decoder
 * (zbarimg in the CI workflow). Usage: php qr-pbm.php <output folder>; writes <n>.pbm and <n>.txt
 * (the text it encodes) for a set of payment links and lengths.
 *
 * @package LatarisPay
 */

if ( PHP_SAPI !== 'cli' || ! isset( $argv[1] ) || ! is_dir( $argv[1] ) ) {
	fwrite( STDERR, "usage: php qr-pbm.php <output folder>\n" );
	exit( 2 );
}
define( 'LATARIS_PAY_CORE', true );
foreach ( array( 'Amount', 'AmountException', 'Address', 'AddressException', 'PaymentUri', 'PaymentUriException', 'QrCode' ) as $c ) {
	require dirname( __DIR__ ) . '/src/Core/' . $c . '.php';
}
use LatarisPay\Core\PaymentUri;
use LatarisPay\Core\QrCode;

$main  = 'lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6';
$texts = array(
	PaymentUri::format( $main, 'main', 150000000 ),
	PaymentUri::format( $main, 'main', 333333334, 'Order 1234 at Test Shop' ),
	PaymentUri::format( $main, 'main', 1, 'Заказ 99 — магазин «Пример»' ),
	PaymentUri::format( $main, 'main', 2100000000000000, str_repeat( 'x', 200 ) ),
	str_repeat( 'lataris:', 120 ),
);
foreach ( $texts as $n => $text ) {
	$m     = QrCode::matrix( $text );
	$scale = 4;
	$size  = count( $m );
	$dim   = ( $size + 8 ) * $scale;
	$rows  = array();
	for ( $y = 0; $y < $dim; $y++ ) {
		$my  = intdiv( $y, $scale ) - 4;
		$row = array();
		for ( $x = 0; $x < $dim; $x++ ) {
			$mx    = intdiv( $x, $scale ) - 4;
			$row[] = ( $my >= 0 && $my < $size && $mx >= 0 && $mx < $size && $m[ $my ][ $mx ] ) ? '1' : '0';
		}
		$rows[] = implode( ' ', $row );
	}
	file_put_contents( $argv[1] . "/$n.pbm", "P1\n$dim $dim\n" . implode( "\n", $rows ) . "\n" );
	file_put_contents( $argv[1] . "/$n.txt", $text );
}
echo count( $texts ), " codes written\n";
