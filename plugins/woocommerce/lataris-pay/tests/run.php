<?php
/**
 * The plugin's self-contained test runner: the money and protocol logic (src/Core), which uses no
 * WordPress function, run with plain PHP. Usage, from the repository root:
 *
 *     php plugins/woocommerce/lataris-pay/tests/run.php
 *
 * Exit status 0 when every test passes, 1 otherwise. Needs only the PHP command line (8.1 or later):
 * no Composer, WordPress or WooCommerce.
 *
 * @package LatarisPay
 */

if ( PHP_SAPI !== 'cli' ) {
	exit( 1 );
}

define( 'LATARIS_PAY_CORE', true );
define( 'LATARIS_PAY_TESTS', __DIR__ );
define( 'LATARIS_PAY_REPO', dirname( __DIR__, 4 ) );

spl_autoload_register(
	static function ( string $class ): void {
		$prefix = 'LatarisPay\\Core\\';
		if ( 0 === strpos( $class, $prefix ) ) {
			$file = dirname( __DIR__ ) . '/src/Core/' . substr( $class, strlen( $prefix ) ) . '.php';
			if ( is_file( $file ) ) {
				require $file;
			}
		}
	}
);

/** Tests and failures. */
final class T {
	/** @var array<int,array{0:string,1:callable}> */
	public static $tests = array();
	/** @var int */
	public static $checks = 0;
	/** @var string[] */
	public static $failures = array();
	/** @var string */
	public static $current = '';
}

/**
 * Register a test.
 *
 * @param string   $name Name.
 * @param callable $fn   Body.
 */
function test( string $name, callable $fn ): void {
	T::$tests[] = array( $name, $fn );
}

/**
 * Check a condition.
 *
 * @param bool   $ok   Condition.
 * @param string $what What was checked.
 */
function check( bool $ok, string $what ): void {
	++T::$checks;
	if ( ! $ok ) {
		T::$failures[] = T::$current . ': ' . $what;
	}
}

/**
 * Check equality (strict).
 *
 * @param mixed  $expected Expected.
 * @param mixed  $actual   Actual.
 * @param string $what     What was checked.
 */
function same( $expected, $actual, string $what ): void {
	check( $expected === $actual, $what . ' (expected ' . var_export( $expected, true ) . ', got ' . var_export( $actual, true ) . ')' );
}

/**
 * Check that `$fn` throws `$class`; returns the exception (or null).
 *
 * @param string   $class Exception class.
 * @param callable $fn    Body.
 * @param string   $what  What was checked.
 */
function throws( string $class, callable $fn, string $what ): ?Throwable {
	try {
		$fn();
	} catch ( Throwable $e ) {
		check( $e instanceof $class, $what . ' (threw ' . get_class( $e ) . ': ' . $e->getMessage() . ')' );
		return $e;
	}
	check( false, $what . ' (nothing thrown)' );
	return null;
}

foreach ( glob( __DIR__ . '/*Test.php' ) as $file ) {
	require $file;
}
require __DIR__ . '/QrDecoder.php';

foreach ( T::$tests as list( $name, $fn ) ) {
	T::$current = $name;
	$before     = count( T::$failures );
	try {
		$fn();
	} catch ( Throwable $e ) {
		T::$failures[] = $name . ': uncaught ' . get_class( $e ) . ': ' . $e->getMessage() . ' at ' . basename( $e->getFile() ) . ':' . $e->getLine();
	}
	echo ( count( T::$failures ) === $before ? 'ok   ' : 'FAIL ' ), $name, "\n";
}

echo "\n", count( T::$tests ), ' tests, ', T::$checks, ' checks, ', count( T::$failures ), " failures\n";
foreach ( T::$failures as $f ) {
	echo '  - ', $f, "\n";
}
exit( T::$failures ? 1 : 0 );
