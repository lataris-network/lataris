<?php
/**
 * The few WordPress and WooCommerce functions and classes the plugin's WordPress layer calls,
 * written as plain in-memory stand-ins so the order flow can run under the test runner. They copy
 * the documented behaviour the plugin relies on (statuses, notes, meta, options, transients, an
 * atomic insert), nothing more. The real thing runs in the CI workflow.
 *
 * @package LatarisPay
 */

define( 'ABSPATH', __DIR__ . '/' );
define( 'MINUTE_IN_SECONDS', 60 );
define( 'DAY_IN_SECONDS', 86400 );
define( 'HOUR_IN_SECONDS', 3600 );
define( 'LATARIS_PAY_VERSION', 'test' );
define( 'LATARIS_PAY_FILE', dirname( __DIR__ ) . '/lataris-pay.php' );
define( 'LATARIS_PAY_DIR', dirname( __DIR__ ) );

spl_autoload_register(
	static function ( string $class ): void {
		$prefix = 'LatarisPay\\WP\\';
		if ( 0 === strpos( $class, $prefix ) ) {
			$file = dirname( __DIR__ ) . '/src/WP/' . substr( $class, strlen( $prefix ) ) . '.php';
			if ( is_file( $file ) ) {
				require $file;
			}
		}
	}
);

/** The stand-ins' state. */
final class WPS {
	/** @var array<string,mixed> */
	public static $options = array();
	/** @var array<string,mixed> */
	public static $transients = array();
	/** @var array<int,WC_Order> */
	public static $orders = array();
	/** @var array<int,array{0:string,1:string}> */
	public static $notices = array();
	/** @var string[] */
	public static $log = array();
	/** @var FakeWallet|null */
	public static $wallet = null;
	/** @var bool */
	public static $cart_emptied = false;
	/** @var string The currency the shop shows now (a currency switcher can change it). */
	public static $currency = 'LTR';
	/** @var string[] Errors added on the settings page. */
	public static $admin_errors = array();
	/** @var array<string,array<int,callable>> Filters added (only `pre_http_*` ones run, as WordPress would run them). */
	public static $filters = array();
	/** @var string[] The proxy decision WordPress made for each request: "proxy" or "direct". */
	public static $proxy = array();
	/** @var bool Whether this is a multisite network. */
	public static $multisite = false;
	/** @var string[] The current user's capabilities. */
	public static $caps = array( 'manage_options', 'manage_woocommerce' );
	/** @var int The current site of a multisite network. */
	public static $blog = 1;
	/** @var int[] The network's sites. */
	public static $sites = array( 1 );
	/** @var array<int,string> Options deleted, as "site:name". */
	public static $deleted = array();
	/** @var bool Whether WP_PROXY_HOST is set. */
	public static $proxy_configured = false;
	/** @var bool Orders in the posts table (true) or in WooCommerce's order tables (false): see wc_get_orders() below. */
	public static $posts_storage = false;

	/** Clear everything. */
	public static function reset(): void {
		self::$options      = array();
		self::$transients   = array();
		self::$orders       = array();
		self::$notices      = array();
		self::$log          = array();
		self::$wallet       = null;
		self::$cart_emptied = false;
		self::$currency     = 'LTR';
		self::$admin_errors = array();
		self::$filters      = array();
		self::$proxy        = array();
		self::$proxy_configured = false;
		self::$posts_storage    = false;
		self::$multisite        = false;
		self::$blog             = 1;
		self::$sites            = array( 1 );
		self::$deleted          = array();
		self::$caps             = array( 'manage_options', 'manage_woocommerce' );
	}
}

// phpcs:disable -- test stand-ins.
function __( $t, $d = '' ) { return $t; }
function esc_html__( $t, $d = '' ) { return htmlspecialchars( $t, ENT_QUOTES ); }
function esc_attr__( $t, $d = '' ) { return htmlspecialchars( $t, ENT_QUOTES ); }
function esc_html( $t ) { return htmlspecialchars( (string) $t, ENT_QUOTES ); }
function esc_attr( $t ) { return htmlspecialchars( (string) $t, ENT_QUOTES ); }
function esc_url( $u, $protocols = null ) { return htmlspecialchars( (string) $u, ENT_QUOTES ); }
function add_action( ...$a ) {}
function add_filter( $hook, $cb, $prio = 10, $args = 1 ) {
	if ( 0 === strpos( $hook, 'pre_http_' ) || 'woocommerce_order_data_store_cpt_get_orders_query' === $hook ) {
		WPS::$filters[ $hook ][] = $cb;
	}
	return true;
}
function remove_filter( $hook, $cb, $prio = 10 ) {
	foreach ( WPS::$filters[ $hook ] ?? array() as $i => $f ) {
		if ( $f === $cb ) {
			unset( WPS::$filters[ $hook ][ $i ] );
		}
	}
	return true;
}
function apply_filters( $hook, $value, ...$a ) {
	foreach ( WPS::$filters[ $hook ] ?? array() as $f ) {
		$value = $f( $value, ...$a );
	}
	return $value;
}
function is_multisite() { return WPS::$multisite; }
function current_user_can( $cap ) { return in_array( $cap, WPS::$caps, true ); }
/** What wp_die() does: stop the request. */
final class WpDie extends \RuntimeException {}
function wp_die( $msg = '', $title = '', $args = array() ) { throw new WpDie( (string) $msg ); }
function check_admin_referer( $action ) { return 1; }
function wp_unslash( $v ) { return $v; }
function sanitize_key( $k ) { return preg_replace( '/[^a-z0-9_\-]/', '', strtolower( (string) $k ) ); }
function get_option( $k, $d = false ) { return WPS::$options[ $k ] ?? $d; }
function update_option( $k, $v, $autoload = null ) { WPS::$options[ $k ] = $v; return true; }
function delete_option( $k ) { unset( WPS::$options[ $k ] ); WPS::$deleted[] = WPS::$blog . ':' . $k; return true; }
function get_sites( $args = array() ) { return WPS::$sites; }
function switch_to_blog( $id ) { WPS::$blog = (int) $id; return true; }
function restore_current_blog() { WPS::$blog = 1; return true; }
function get_transient( $k ) { return WPS::$transients[ $k ] ?? false; }
function set_transient( $k, $v, $ttl = 0 ) { WPS::$transients[ $k ] = $v; return true; }
function get_bloginfo( $what = '' ) { return 'Test Shop'; }
function wp_specialchars_decode( $t, $q = 0 ) { return htmlspecialchars_decode( $t, ENT_QUOTES ); }
function wp_date( $format, $ts = null ) { return gmdate( 'Y-m-d H:i', (int) $ts ); }
function wp_json_encode( $v ) { return json_encode( $v ); }
function wc_format_decimal( $v ) { return is_string( $v ) ? $v : (string) $v; }
function rest_url( $p = '' ) { return 'https://shop.test/wp-json/' . $p; }
function add_query_arg( $args, $url ) { return $url . '?' . http_build_query( $args ); }
function path_is_absolute( $p ) { return '' !== $p && '/' === $p[0]; }
function absint( $v ) { return abs( (int) $v ); }
function sanitize_text_field( $v ) { return trim( (string) $v ); }
function is_wp_error( $v ) { return $v instanceof WP_Error; }
function wp_remote_retrieve_response_code( $r ) { return $r['response']['code']; }
function wp_remote_retrieve_body( $r ) { return $r['body']; }
function wp_enqueue_style( $h ) {}
function wp_enqueue_script( $h ) {}
function get_woocommerce_currency() { return WPS::$currency; }
function wc_get_order_statuses() { return array( 'wc-pending' => 'Pending', 'wc-processing' => 'Processing', 'wc-on-hold' => 'On hold', 'wc-completed' => 'Completed', 'wc-cancelled' => 'Cancelled', 'wc-refunded' => 'Refunded', 'wc-failed' => 'Failed' ); }
function wc_add_notice( $m, $type = 'success' ) { WPS::$notices[] = array( $type, $m ); }
function wc_get_order( $id ) { return WPS::$orders[ (int) $id ] ?? false; }
function wc_get_logger() { return new class() { public function warning( $m, $c = array() ) { WPS::$log[] = $m; } }; }
function WC() { return (object) array( 'cart' => new class() { public function empty_cart() { WPS::$cart_emptied = true; } } ); }

/** The wallet service is reached through wp_remote_post: hand the request to the fake. */
function wp_remote_post( $url, $args ) {
	// As WP_HTTP_Proxy::send_through_proxy(): the filter decides first, then the configured proxy.
	$host  = (string) parse_url( $url, PHP_URL_HOST );
	$check = parse_url( $url );
	$pre   = apply_filters( 'pre_http_send_through_proxy', null, $url, $check, 'http://shop.example' );
	WPS::$proxy[] = null !== $pre ? ( $pre ? 'proxy' : 'direct' ) : ( WPS::$proxy_configured && ! in_array( $host, array( 'localhost', 'shop.example' ), true ) ? 'proxy' : 'direct' );
	try {
		$r = WPS::$wallet->post( $url, $args['headers'], $args['body'], $args['timeout'] );
	} catch ( \LatarisPay\Core\WalletException $e ) {
		return new WP_Error( 'http_request_failed', 'cURL error 7: Failed to connect' );
	}
	check( 0 === $args['redirection'] && true === $args['sslverify'], 'no redirects, TLS verified' );
	return array( 'response' => array( 'code' => $r['status'] ), 'body' => $r['body'] );
}

function wc_get_orders( $q ) {
	// WooCommerce's posts-table storage drops a caller's meta_query: only what a filter on
	// woocommerce_order_data_store_cpt_get_orders_query puts into the WP_Query arguments is asked.
	// Its order tables take meta_query as given.
	if ( WPS::$posts_storage ) {
		$args            = apply_filters( 'woocommerce_order_data_store_cpt_get_orders_query', array( 'meta_query' => array() ), $q, null );
		$q['meta_query'] = $args['meta_query'];
	}
	$out = array();
	foreach ( WPS::$orders as $id => $o ) {
		if ( isset( $q['payment_method'] ) && $o->get_payment_method() !== $q['payment_method'] ) {
			continue;
		}
		foreach ( $q['meta_query'] ?? array() as $m ) {
			$v = (string) $o->get_meta( $m['key'] );
			$c = $m['compare'] ?? '=';
			if ( '=' === $c && $v !== (string) $m['value'] ) {
				continue 2;
			}
			if ( '<=' === $c && ! ( '' !== $v && (int) $v <= (int) $m['value'] ) ) {
				continue 2;
			}
		}
		$out[] = $id;
	}
	// Ordering by a named meta_query clause, as WP_Query and the order tables do.
	if ( is_array( $q['orderby'] ?? null ) ) {
		$clause = array_key_first( $q['orderby'] );
		$key    = $q['meta_query'][ $clause ]['key'];
		usort( $out, static fn( $a, $b ) => array( (int) WPS::$orders[ $a ]->get_meta( $key ), $a ) <=> array( (int) WPS::$orders[ $b ]->get_meta( $key ), $b ) );
	}
	return array_slice( $out, 0, $q['limit'] ?? 10 );
}

class WP_Error {
	public $code; public $message;
	public function __construct( $c = '', $m = '' ) { $this->code = $c; $this->message = $m; }
	public function get_error_code() { return $this->code; }
	public function get_error_message() { return $this->message; }
}

/** The options table, enough for Lock: an atomic INSERT IGNORE, a read and a delete. */
final class StubWpdb {
	public $options = 'wp_options';
	/** @var array<string,string> */
	public $rows = array();
	public function prepare( $sql, ...$args ) { return json_encode( array( $sql, $args ) ); }
	public function esc_like( $t ) { return addcslashes( $t, '_%\\' ); }
	public function query( $p ) {
		list( $sql, $args ) = json_decode( $p, true );
		if ( 0 === strpos( $sql, 'INSERT IGNORE' ) ) {
			if ( isset( $this->rows[ $args[0] ] ) ) {
				return 0;
			}
			$this->rows[ $args[0] ] = $args[1];
			return 1;
		}
		if ( 0 === strpos( $sql, 'DELETE' ) ) {
			$match = static function ( $have, $want ) use ( $sql ) {
				if ( false !== strpos( $sql, 'LIKE' ) ) {
					return 0 === substr_compare( $have, ltrim( $want, '%' ), -strlen( ltrim( $want, '%' ) ) );
				}
				return $have === $want;
			};
			if ( isset( $this->rows[ $args[0] ] ) && ( ! isset( $args[1] ) || $match( $this->rows[ $args[0] ], $args[1] ) ) ) {
				unset( $this->rows[ $args[0] ] );
				return 1;
			}
			return 0;
		}
		return false;
	}
	public function get_var( $p ) {
		list( , $args ) = json_decode( $p, true );
		return $this->rows[ $args[0] ] ?? null;
	}
}
$GLOBALS['wpdb'] = new StubWpdb();

/** An order, as far as the plugin uses one. */
class WC_Order {
	public $id; public $status = 'pending'; public $meta = array(); public $saved_meta = array(); public $notes = array();
	public $total = '10.00'; public $currency = 'LTR'; public $method = 'lataris_pay'; public $transaction = ''; public $key = 'wc_order_abc123';
	public $paid_calls = 0; public $result;
	/** @var array<int,array{0:string,1:string}> Customer emails sent, as [status, text]. */
	public $emails = array();
	/** @var array<int,array{0:string,1:array}> What was in the database when each status was saved. */
	public $status_saves = array();
	/** As WooCommerce does on a status change: save the order, then send the customer's email for it. */
	protected function status_saved( $status ) {
		$this->save();
		$this->status_saves[] = array( $status, $this->saved_meta );
		$ids = array( 'on-hold' => 'customer_on_hold_order', 'processing' => 'customer_processing_order', 'completed' => 'customer_completed_order' );
		if ( isset( $ids[ $status ] ) ) {
			ob_start();
			\LatarisPay\WP\PaymentBox::email( $this, false, true, (object) array( 'id' => $ids[ $status ] ) );
			$this->emails[] = array( $status, (string) ob_get_clean() );
		}
	}
	public function __construct( $id ) { $this->id = $id; WPS::$orders[ $id ] = $this; }
	public function get_id() { return $this->id; }
	public function get_payment_method() { return $this->method; }
	public function get_meta( $k ) { return $this->meta[ $k ] ?? ''; }
	public function update_meta_data( $k, $v ) { $this->meta[ $k ] = $v; }
	public function delete_meta_data( $k ) { unset( $this->meta[ $k ] ); }
	public function save() { $this->saved_meta = $this->meta; return $this->id; }
	public function get_total( $ctx = 'view' ) { return $this->total; }
	public function get_currency() { return $this->currency; }
	public function get_order_number() { return (string) $this->id; }
	public function get_order_key() { return $this->key; }
	public function add_order_note( $n ) { $this->notes[] = $n; }
	public function get_status() { return $this->status; }
	public function has_status( $s ) { return in_array( $this->status, (array) $s, true ); }
	public function update_status( $s, $note = '' ) { $this->status = $s; if ( '' !== $note ) { $this->notes[] = $note; } $this->status_saved( $s ); return true; }
	public function set_transaction_id( $t ) { $this->transaction = $t; }
	public function needs_processing() { return true; }
	public function payment_complete( $t = '' ) {
		if ( ! in_array( $this->status, array( 'on-hold', 'pending', 'failed', 'cancelled' ), true ) ) {
			return false;
		}
		++$this->paid_calls;
		$this->transaction = $t;
		$this->status      = 'processing';
		$this->status_saved( 'processing' );
		return true;
	}
	public function get_edit_order_url() { return 'https://shop.test/wp-admin/post.php?post=' . $this->id; }
}

/** The settings page's error list. */
class WC_Admin_Settings {
	public static function add_error( $m ) { WPS::$admin_errors[] = $m; }
}

/** The gateway base class, enough for process_payment. */
abstract class WC_Payment_Gateway {
	public $id; public $method_title; public $method_description; public $has_fields; public $supports; public $form_fields; public $title; public $description; public $settings = array();
	public function init_settings() { $this->settings = get_option( 'woocommerce_' . $this->id . '_settings', array() ); }
	public function get_option( $k, $d = '' ) { return $this->settings[ $k ] ?? ( $this->form_fields[ $k ]['default'] ?? $d ); }
	public function get_return_url( $order = null ) { return 'https://shop.test/checkout/order-received/' . $order->get_id() . '/'; }
	public function is_available() { return 'yes' === $this->get_option( 'enabled' ); }
}

class WP_REST_Request {
	public $headers = array(); public $body = ''; public $params = array();
	public function get_header( $k ) { return $this->headers[ strtolower( $k ) ] ?? null; }
	public function get_body() { return $this->body; }
	public function get_param( $k ) { return $this->params[ $k ] ?? null; }
}

class WP_REST_Response {
	public $data; public $status; public $headers = array();
	public function __construct( $data = null, $status = 200 ) { $this->data = $data; $this->status = $status; }
	public function header( $k, $v ) { $this->headers[ $k ] = $v; }
}
// phpcs:enable
