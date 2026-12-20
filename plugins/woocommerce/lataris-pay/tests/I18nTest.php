<?php
/**
 * Translations: every gettext call uses a plain string and the lataris-pay text domain, strings
 * with placeholders carry numbered placeholders and a translators: comment, and the .pot file is
 * current with the sources.
 *
 * @package LatarisPay
 */

require_once dirname( __DIR__, 2 ) . '/tools/make-pot.php';

test(
	'every string is translatable in one text domain, and languages/lataris-pay.pot is current',
	static function (): void {
		$errors = array();
		$pot    = ltrpay_pot( $errors );
		same( array(), $errors, 'no gettext call breaks the rules' );
		check( substr_count( $pot, "\nmsgid \"" ) > 100, 'the strings were found' );
		same( $pot, (string) file_get_contents( dirname( __DIR__ ) . '/languages/lataris-pay.pot' ), 'the .pot file is current (run php plugins/woocommerce/tools/make-pot.php)' );
		$all = '';
		foreach ( array_merge( glob( dirname( __DIR__ ) . '/src/WP/*.php' ), array( dirname( __DIR__ ) . '/lataris-pay.php' ) ) as $f ) {
			$all .= file_get_contents( $f );
		}
		check( 1 !== preg_match( "/load_plugin_textdomain\\(\\s*'(?!lataris-pay')/", $all ), 'the text domain loaded is lataris-pay' );
		check( false !== strpos( $all, 'Text Domain:          lataris-pay' ), 'the plugin header names the text domain' );
	}
);

test(
	'the plugin files refuse direct access and use no eval or remote include',
	static function (): void {
		$root = dirname( __DIR__ );
		$it   = new RecursiveIteratorIterator( new RecursiveDirectoryIterator( $root, FilesystemIterator::SKIP_DOTS ) );
		foreach ( $it as $f ) {
			$path = $f->getPathname();
			if ( 'php' !== $f->getExtension() || false !== strpos( $path, '/tests/' ) ) {
				continue;
			}
			$text = (string) file_get_contents( $path );
			$name = substr( $path, strlen( $root ) + 1 );
			if ( 'index.php' === basename( $path ) ) {
				same( "<?php\n// Silence is golden.\n", $text, $name . ' is empty' );
				continue;
			}
			$guard = 'uninstall.php' === $name ? "defined( 'WP_UNINSTALL_PLUGIN' ) || exit;" : ( 0 === strpos( $name, 'src/Core/' ) ? "defined( 'LATARIS_PAY_CORE' ) || exit;" : "defined( 'ABSPATH' ) || exit;" );
			check( false !== strpos( $text, $guard ), $name . ' refuses direct access' );
			foreach ( array( 'eval(', 'base64_decode', 'create_function', 'shell_exec', 'passthru', 'system(', 'proc_open', 'popen(', 'curl_', 'file_get_contents( \'http', 'wp_remote_get', 'unserialize(' ) as $bad ) {
				check( false === strpos( $text, $bad ), $name . ' has no ' . $bad );
			}
			check( 1 !== preg_match( '/\b(require|include)(_once)?\s*\(?\s*[\'"]https?:/', $text ), $name . ' includes nothing remote' );
		}
		foreach ( array( 'src', 'src/Core', 'src/WP', 'assets', 'assets/js', 'assets/css', 'languages' ) as $dir ) {
			check( is_file( $root . '/' . $dir . '/index.php' ), $dir . ' has an index.php' );
		}
		// The only HTTP request the plugin makes is to the wallet service, through WpTransport.
		$posts = array();
		foreach ( glob( $root . '/src/WP/*.php' ) as $f ) {
			if ( preg_match( '/\bwp_(safe_)?remote_(post|get|request|head)\s*\(/', (string) file_get_contents( $f ) ) ) {
				$posts[] = basename( $f );
			}
		}
		same( array( 'WpTransport.php' ), $posts, 'one place makes HTTP requests' );
		foreach ( glob( $root . '/assets/js/*.js' ) as $f ) {
			$js = (string) file_get_contents( $f );
			check( 1 !== preg_match( '#https?://#', $js ), basename( $f ) . ' names no outside address' );
		}
	}
);

test(
	'the credential and the webhook secret never reach output, logs or the browser',
	static function (): void {
		$root = dirname( __DIR__ );
		foreach ( glob( $root . '/src/WP/*.php' ) as $f ) {
			$text = (string) file_get_contents( $f );
			$name = basename( $f );
			foreach ( preg_split( '/\n/', $text ) as $n => $line ) {
				$sensitive = preg_match( "/\\['(credential|webhook_secret)'\\]|webhook_secret\\(\\)|credential\\(\\)|read_cookie\\(/", $line );
				$outputs   = preg_match( '/\becho\b|\bprint\b|Log::|add_order_note|wc_add_notice|wp_localize_script|get_payment_method_data|esc_attr\(\s*\$c\[/', $line );
				check( ! ( $sensitive && $outputs ), $name . ':' . ( $n + 1 ) . ' does not output a secret' );
			}
		}
		$page = (string) file_get_contents( $root . '/src/WP/ConnectionPage.php' );
		check( 1 === substr_count( $page, 'name="credential" value=""' ), 'the credential field is always empty' );
		check( 1 === substr_count( $page, 'name="webhook_secret" value=""' ), 'the secret field is always empty' );
	}
);

test(
	'no file claims a WordPress or WooCommerce version that nothing has run, and an older WooCommerce is refused at start',
	static function (): void {
		$root  = dirname( __DIR__ );
		$files = array( $root . '/readme.txt', $root . '/lataris-pay.php', dirname( $root, 3 ) . '/docs/WOOCOMMERCE.md' );
		foreach ( $files as $f ) {
			$text = (string) file_get_contents( $f );
			check( 0 === preg_match( '/tested up to|tested with WordPress/i', $text ), basename( $f ) . ': no "tested up to" claim' );
		}
		check( false === \LatarisPay\WP\Plugin::wc_supported( '8.4.3' ), 'WooCommerce 8.4: refused' );
		check( true === \LatarisPay\WP\Plugin::wc_supported( '8.5.0' ), 'WooCommerce 8.5: accepted' );
		check( true === \LatarisPay\WP\Plugin::wc_supported( '11.4.1' ), 'WooCommerce 11.4: accepted' );
		check( false === \LatarisPay\WP\Plugin::wc_supported( '' ), 'no version: refused' );
	}
);

test(
	'uninstall on a multisite network cleans every site',
	static function (): void {
		WPS::reset();
		WPS::$multisite = true;
		WPS::$sites     = array( 1, 2, 5 );
		if ( ! defined( 'WP_UNINSTALL_PLUGIN' ) ) {
			define( 'WP_UNINSTALL_PLUGIN', 'lataris-pay/lataris-pay.php' );
		}
		require dirname( __DIR__ ) . '/uninstall.php';
		foreach ( array( 1, 2, 5 ) as $site ) {
			check( in_array( $site . ':lataris_pay_connection', WPS::$deleted, true ), 'site ' . $site . ': the connection (with its credential) is removed' );
			check( in_array( $site . ':woocommerce_lataris_pay_settings', WPS::$deleted, true ), 'site ' . $site . ': the payment settings are removed' );
		}
		same( 1, WPS::$blog, 'back on the first site' );
	}
);
