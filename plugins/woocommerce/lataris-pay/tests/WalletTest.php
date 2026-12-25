<?php
/**
 * The wallet client: what it sends, which methods it may call, and how it checks answers.
 *
 * @package LatarisPay
 */

use LatarisPay\Core\Amount;
use LatarisPay\Core\Invoice;
use LatarisPay\Core\PaymentUri;
use LatarisPay\Core\Transport;
use LatarisPay\Core\WalletClient;
use LatarisPay\Core\WalletException;

const W_ADDR  = 'rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz';
const W_ADDR2 = 'rlt1zqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurs9gs38f';
const W_TX1   = '1111111111111111111111111111111111111111111111111111111111111111';
const W_TX2   = '2222222222222222222222222222222222222222222222222222222222222222';

/** A stand-in wallet service: answers from a queue and records each request. */
final class FakeWallet implements Transport {
	/** @var array<int,array{url:string,headers:array<string,string>,body:string}> */
	public $requests = array();
	/** @var array<int,callable|array{status:int,body:string}> */
	public $answers = array();
	/** {@inheritDoc} */
	public function post( string $url, array $headers, string $body, int $timeout ): array {
		$this->requests[] = array(
			'url'     => $url,
			'headers' => $headers,
			'body'    => $body,
		);
		// The questions before an order loses its standing, unless a test answers them itself: the
		// wallet is at its node's tip, and everything is as it was read a moment ago.
		$asked = json_decode( $body, true );
		$says  = static fn( array $result ): array => array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $asked['id'] ?? null, 'result' => $result ) ) );
		if ( $this->at_tip && array() === $this->answers && 'getwalletinfo' === ( $asked['method'] ?? '' ) ) {
			$this->again = $this->served;
			return $says( array( 'loaded' => true, 'network' => 'regtest', 'synced_height' => 160, 'node_height' => 160, 'sync_error' => null, 'rescanning' => false, 'restore_scanning' => false ) );
		}
		if ( array() !== $this->again && in_array( $asked['method'] ?? '', array( 'getinvoice', 'gettransaction' ), true ) ) {
			return $says( array_shift( $this->again ) );
		}
		$a = array_shift( $this->answers ) ?? $this->fallback;
		if ( null === $a ) {
			throw new WalletException( WalletException::UNREACHABLE, 'no answer queued' );
		}
		$req  = json_decode( $body, true );
		$resp = is_callable( $a ) ? $a( $req ) : $a;
		$d    = json_decode( $resp['body'], true );
		if ( in_array( $req['method'], array( 'getinvoice', 'createinvoice' ), true ) && isset( $d['result']['address'] ) ) {
			$this->invoice = $d['result'];
			$this->served  = array();
		}
		// A work answer (work()) queued for gettransaction becomes the whole transaction, paying the
		// last invoice served: in a block when the work says so, first seen a minute after the
		// invoice was made, for an equal share of what the invoice received (each overridable).
		if ( 'gettransaction' === $req['method'] && is_array( $d['result'] ?? null ) && array_key_exists( 'blocks_on_top', $d['result'] ) && ! isset( $d['result']['decoded'] ) ) {
			$d['result']   = self::tx_from_work( (string) $req['params']['txid'], $d['result'], $this->invoice );
			$resp['body']  = json_encode( $d );
		}
		if ( in_array( $req['method'], array( 'getinvoice', 'gettransaction' ), true ) && is_array( $d['result'] ?? null ) ) {
			$this->served[] = $d['result'];
		}
		return $resp;
	}
	/** @var bool Answer getwalletinfo as a wallet at its node's tip, without the queue. */
	public $at_tip = false;
	/** @var array<int,array<string,mixed>> The last invoice this fake served, and the transactions after it. */
	private $served = array();
	/** @var array<int,array<string,mixed>> Those of them still to serve once more. */
	private $again = array();
	/** @var callable|null Answers every request once the queue is empty. */
	public $fallback = null;
	/** @var array<string,mixed> The last invoice this fake served. */
	public $invoice = array();
	/**
	 * A gettransaction answer from a work answer.
	 *
	 * @param string              $txid Transaction id.
	 * @param array<string,mixed> $work The work, with optional '_tx' overrides: time, value, confirmations, status, no_work.
	 * @param array<string,mixed> $inv  The invoice.
	 */
	public static function tx_from_work( string $txid, array $work, array $inv ): array {
		$tx = $work['_tx'] ?? array();
		unset( $work['_tx'] );
		$n         = max( 1, count( $inv['txids'] ?? array() ) );
		$value     = $tx['value'] ?? intdiv( (int) ( $inv['received_units'] ?? 0 ), $n );
		$confirmed = 'confirmed' === $work['status'];
		$status    = $tx['status'] ?? ( $confirmed ? 'confirmed' : ( 'dropped' === $work['status'] ? 'dropped' : 'pending' ) );
		return array(
			'txid'          => $txid,
			'status'        => $status,
			'confirmations' => $tx['confirmations'] ?? ( 'confirmed' === $status ? max( 1, (int) $work['blocks_on_top'] ) : 0 ),
			'time'          => $tx['time'] ?? ( (int) ( $inv['created'] ?? 0 ) + 60 ),
			'decoded'       => array(
				'vout' => array(
					array( 'n' => 0, 'lock' => array( 'address' => $inv['address'] ?? '' ), 'value' => Amount::format_fixed( $value ), 'value_units' => $value ),
					array( 'n' => 1, 'lock' => array( 'address' => W_ADDR2 ), 'value' => '1.00000000', 'value_units' => 100000000 ),
				),
			),
			'work'          => empty( $tx['no_work'] ) ? $work : null,
		);
	}
	/**
	 * Queue a result for the next request (echoing its id).
	 *
	 * @param mixed $result Result.
	 */
	public function result( $result ): void {
		$this->answers[] = static function ( array $req ) use ( $result ): array {
			return array(
				'status' => 200,
				'body'   => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => $result ) ),
			);
		};
	}
}

/**
 * An invoice as the wallet service writes it.
 *
 * @param array<string,mixed> $o Overrides: units, status, late, confirmations, received, unconfirmed, txids, address, id.
 */
function inv( array $o = array() ): array {
	$units = $o['units'] ?? 150000000;
	$addr  = $o['address'] ?? W_ADDR;
	$recv  = $o['received'] ?? 0;
	$unc   = $o['unconfirmed'] ?? 0;
	$i     = array(
		'id'            => $o['id'] ?? 7,
		'address'       => $addr,
		'uri'           => $o['uri'] ?? PaymentUri::format( $addr, $o['network'] ?? 'regtest', $units, 'Order 12' ),
		'label'         => 'Order 12',
		'message'       => null,
		'created'       => 1767225600,
		'expires'       => 1767229200,
		'status'        => $o['status'] ?? 'unpaid',
		'late'          => $o['late'] ?? false,
		'confirmations' => $o['confirmations'] ?? 0,
		'txids'         => $o['txids'] ?? array(),
		'amount'        => Amount::format_fixed( $units ),
		'amount_units'  => $units,
		'received'      => Amount::format_fixed( $recv ),
		'received_units' => $recv,
		'unconfirmed'   => Amount::format_fixed( $unc ),
		'unconfirmed_units' => $unc,
	);
	return array_merge( $i, $o['raw'] ?? array() );
}

/**
 * A client on a fake wallet.
 *
 * @param FakeWallet $w Fake.
 */
function client( FakeWallet $w, string $cred = '__cookie__:' . 'ab' ): WalletClient {
	return new WalletClient( 'http://127.0.0.1:47534/', static fn() => $cred, $w, 'regtest' );
}

test(
	'createinvoice is sent with the amount as a decimal string, and its answer is checked',
	static function (): void {
		$w = new FakeWallet();
		$w->result( inv( array( 'units' => 333333334 ) ) );
		$i   = client( $w )->create_invoice( 333333334, 'Order 12', 3600 );
		$req = json_decode( $w->requests[0]['body'], true );
		same( 'createinvoice', $req['method'], 'method' );
		same( '3.33333334', $req['params']['amount'], 'amount as a decimal string, never a number' );
		same( 3600, $req['params']['expires_in'], 'expiry' );
		same( 'Order 12', $req['params']['label'], 'label' );
		same( '2.0', $req['jsonrpc'], 'JSON-RPC 2.0' );
		same( 'application/json', $w->requests[0]['headers']['Content-Type'], 'content type' );
		same( 'Basic ' . base64_encode( '__cookie__:ab' ), $w->requests[0]['headers']['Authorization'], 'Basic auth' );
		check( ! isset( $w->requests[0]['headers']['Origin'] ), 'no Origin header (the wallet refuses another site\'s)' );
		same( 333333334, $i->amount, 'amount' );
		same( W_ADDR, $i->address, 'address' );
		check( false === strpos( $w->requests[0]['body'], '\\/' ), 'no escaped slashes' );
	}
);

test(
	'createinvoice answers that ask for something else are refused',
	static function (): void {
		$cases = array(
			'another amount'                   => inv( array( 'units' => 150000001 ) ),
			'a link to another address'        => inv( array( 'uri' => PaymentUri::format( W_ADDR2, 'regtest', 150000000 ) ) ),
			'a link for another amount'        => inv( array( 'uri' => PaymentUri::format( W_ADDR, 'regtest', 150000001 ) ) ),
			'a link without an amount'         => inv( array( 'uri' => PaymentUri::format( W_ADDR, 'regtest' ) ) ),
			'an address of another network'    => inv( array( 'raw' => array( 'address' => 'lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6' ) ) ),
			'amount and amount_units disagree' => inv( array( 'raw' => array( 'amount' => '1.50000001' ) ) ),
			'an unknown status'                => inv( array( 'raw' => array( 'status' => 'final' ) ) ),
			'already paid'                     => inv( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ),
			'a bad txid'                       => inv( array( 'txids' => array( 'xyz' ) ) ),
			'more unconfirmed than received'   => inv( array( 'received' => 1, 'unconfirmed' => 2 ) ),
			'late not a boolean'               => inv( array( 'raw' => array( 'late' => 0 ) ) ),
			'expires before created'           => inv( array( 'raw' => array( 'expires' => 1767225600 ) ) ),
		);
		foreach ( $cases as $what => $answer ) {
			$w = new FakeWallet();
			$w->result( $answer );
			$e = throws( WalletException::class, static fn() => client( $w )->create_invoice( 150000000, 'Order 12', 3600 ), $what );
			same( WalletException::RESPONSE, $e ? $e->kind : '', $what . ': kind' );
		}
		// A units figure written as a JSON float (150000000.0) is not a whole number of units.
		$w            = new FakeWallet();
		$w->answers[] = static fn( array $r ): array => array(
			'status' => 200,
			'body'   => str_replace( '"amount_units":150000000', '"amount_units":150000000.0', json_encode( array( 'jsonrpc' => '2.0', 'id' => $r['id'], 'result' => inv() ) ) ),
		);
		$e = throws( WalletException::class, static fn() => client( $w )->create_invoice( 150000000, 'Order 12', 3600 ), 'a float amount' );
		same( WalletException::RESPONSE, $e ? $e->kind : '', 'a float amount: kind' );
		$w = new FakeWallet();
		throws( WalletException::class, static fn() => client( $w )->create_invoice( 4999, 'x', 60 ), 'below the dust limit: nothing sent' );
		same( 0, count( $w->requests ), 'no request made' );
	}
);

test(
	'getinvoice must return the invoice the order recorded (numbers restart after a restore)',
	static function (): void {
		$w = new FakeWallet();
		$w->result( inv( array( 'status' => 'paid', 'received' => 150000000, 'confirmations' => 3, 'txids' => array( W_TX1 ) ) ) );
		$i = client( $w )->get_invoice( 7, W_ADDR, 150000000 );
		same( 'paid', $i->status, 'status' );
		same( 150000000, $i->confirmed(), 'confirmed' );
		same( array( 'id' => 7 ), json_decode( $w->requests[0]['body'], true )['params'], 'named id' );

		$w = new FakeWallet();
		$w->result( inv( array( 'address' => W_ADDR2 ) ) );
		throws( WalletException::class, static fn() => client( $w )->get_invoice( 7, W_ADDR, 150000000 ), 'another address under the same number' );
		$w = new FakeWallet();
		$w->result( inv( array( 'units' => 200000000 ) ) );
		throws( WalletException::class, static fn() => client( $w )->get_invoice( 7, W_ADDR, 150000000 ), 'another amount under the same number' );
		$w = new FakeWallet();
		$w->result( inv( array( 'id' => 8 ) ) );
		throws( WalletException::class, static fn() => client( $w )->get_invoice( 7, W_ADDR, 150000000 ), 'another number' );
	}
);

test(
	'transport failures, refused credentials, HTTP errors and JSON-RPC errors are told apart',
	static function (): void {
		$kind = static function ( FakeWallet $w, string $cred = '__cookie__:ab' ): string {
			try {
				client( $w, $cred )->wallet_info();
			} catch ( WalletException $e ) {
				return $e->kind;
			}
			return 'none';
		};
		same( WalletException::UNREACHABLE, $kind( new FakeWallet() ), 'unreachable' );
		$w            = new FakeWallet();
		$w->answers[] = array( 'status' => 401, 'body' => '' );
		same( WalletException::AUTH, $kind( $w ), '401' );
		$w            = new FakeWallet();
		$w->answers[] = array( 'status' => 403, 'body' => 'cross-site' );
		same( WalletException::HTTP, $kind( $w ), '403' );
		$w            = new FakeWallet();
		$w->answers[] = array( 'status' => 200, 'body' => '<html>' );
		same( WalletException::RESPONSE, $kind( $w ), 'not JSON' );
		$w            = new FakeWallet();
		$w->answers[] = array( 'status' => 200, 'body' => '{"jsonrpc":"2.0","id":99,"result":{}}' );
		same( WalletException::RESPONSE, $kind( $w ), 'an answer for another request' );
		$w            = new FakeWallet();
		$w->answers[] = static fn( array $r ): array => array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $r['id'], 'error' => array( 'code' => -18, 'message' => 'no wallet loaded' ) ) ) );
		try {
			client( $w )->wallet_info();
			check( false, 'an RPC error throws' );
		} catch ( WalletException $e ) {
			same( WalletException::RPC, $e->kind, 'RPC error kind' );
			same( -18, $e->rpc_code, 'RPC error code' );
		}
		same( WalletException::CREDENTIAL, $kind( new FakeWallet(), '' ), 'no credential: nothing is sent' );
	}
);

test(
	'only the invoice and read methods can ever be called; floats are never sent',
	static function (): void {
		foreach ( array( 'send', 'sendmany', 'sendall', 'unlock', 'revealmnemonic', 'signpslt', 'stop', 'importwatchkeys', 'createwallet', 'bumpfee', 'listinvoices' ) as $m ) {
			throws( WalletException::class, static fn() => WalletClient::request_body( 1, $m, array() ), 'refused: ' . $m );
		}
		throws( WalletException::class, static fn() => WalletClient::request_body( 1, 'createinvoice', array( 'amount' => 1.5 ) ), 'a float amount is refused' );
		same( '{"jsonrpc":"2.0","id":3,"method":"getinvoice","params":{"id":7}}', WalletClient::request_body( 3, 'getinvoice', array( 'id' => 7 ) ), 'request body' );
		same( '{"jsonrpc":"2.0","id":1,"method":"getwalletinfo","params":{}}', WalletClient::request_body( 1, 'getwalletinfo', array() ), 'empty params are an object' );
		$src = (string) file_get_contents( dirname( __DIR__ ) . '/src/Core/WalletClient.php' );
		check( 1 === preg_match_all( "/const ALLOWED = array\\( 'getwalletinfo', 'createinvoice', 'getinvoice', 'gettransaction', 'getwebhookinfo', 'getwebhooksecret' \\);/", $src ), 'the allowed list is exactly these six' );
	}
);

test(
	'gettransaction and getwebhooksecret answers are checked',
	static function (): void {
		// As ltr-walletd writes it (crates/ltr-wallet-api/src/methods.rs, get_transaction).
		$tx = static function ( array $o = array() ): array {
			return array_merge(
				array(
					'status'        => 'confirmed',
					'height'        => 120,
					'position'      => 1,
					'confirmations' => 12,
					'txid'          => W_TX1,
					'time'          => 1767225660,
					'hex'           => '00',
					'decoded'       => array(
						'txid' => W_TX1,
						'vout' => array(
							array( 'n' => 0, 'lock' => array( 'version' => 1, 'type' => 'p2pqh', 'program' => '00', 'address' => W_ADDR ), 'value' => '1.00000000', 'value_units' => 100000000 ),
							array( 'n' => 1, 'lock' => array( 'version' => 1, 'type' => 'p2pqh', 'program' => '00', 'address' => W_ADDR2 ), 'value' => '7.00000000', 'value_units' => 700000000 ),
							array( 'n' => 2, 'lock' => array( 'version' => 1, 'type' => 'p2pqh', 'program' => '00', 'address' => W_ADDR ), 'value' => '0.50000000', 'value_units' => 50000000 ),
						),
					),
					'received'      => '8.50000000',
					'work'          => array( 'status' => 'confirmed', 'available' => true, 'blocks_on_top' => 12, 'seconds_of_work' => 700, 'work_on_top' => '0x10', 'rate' => 3 ),
				),
				$o
			);
		};
		$w = new FakeWallet();
		$w->result( $tx() );
		$t = client( $w )->transaction( W_TX1, W_ADDR );
		same( 'gettransaction', json_decode( $w->requests[0]['body'], true )['method'], 'method' );
		same( 150000000, $t['value'], 'only the outputs to the invoice address count, all of them' );
		same( 1767225660, $t['time'], 'first seen' );
		same( 12, $t['confirmations'], 'confirmations' );
		same( 700, $t['work']['seconds_of_work'], 'seconds of work' );
		same( 12, $t['work']['blocks_on_top'], 'blocks on top' );
		$w = new FakeWallet();
		$w->result( $tx( array( 'work' => array( 'status' => 'confirmed', 'available' => true, 'blocks_on_top' => 12, 'seconds_of_work' => null ) ) ) );
		same( null, client( $w )->transaction( W_TX1, W_ADDR )['work']['seconds_of_work'], 'no rate yet: null' );
		$w = new FakeWallet();
		$w->result( $tx( array( 'status' => 'pending', 'confirmations' => 0, 'work' => null ) ) );
		same( null, client( $w )->transaction( W_TX1, W_ADDR )['work'], 'not in a block: no work needed' );
		$bad = array(
			'no work for a payment in a block' => array( 'work' => null ),
			'seconds as text'                  => array( 'work' => array( 'status' => 'confirmed', 'available' => true, 'blocks_on_top' => 12, 'seconds_of_work' => '700' ) ),
			'in a block with no confirmations' => array( 'confirmations' => 0 ),
			'pending with confirmations'       => array( 'status' => 'pending' ),
			'another transaction'              => array( 'txid' => W_TX2 ),
			'time as text'                     => array( 'time' => '1767225660' ),
			'no outputs'                       => array( 'decoded' => array() ),
			'units as text'                    => array( 'decoded' => array( 'vout' => array( array( 'lock' => array( 'address' => W_ADDR ), 'value_units' => '100000000' ) ) ) ),
		);
		foreach ( $bad as $what => $o ) {
			$w = new FakeWallet();
			$w->result( $tx( $o ) );
			throws( WalletException::class, static fn() => client( $w )->transaction( W_TX1, W_ADDR ), $what );
		}
		throws( WalletException::class, static fn() => client( new FakeWallet() )->transaction( 'nothex', W_ADDR ), 'a malformed txid is not sent' );
		$w = new FakeWallet();
		$w->result( array( 'secret' => str_repeat( 'ab', 32 ), 'header' => 'Lataris-Webhook-Signature' ) );
		same( str_repeat( 'ab', 32 ), client( $w )->webhook_secret(), 'secret' );
		$w = new FakeWallet();
		$w->result( array( 'secret' => 'short' ) );
		throws( WalletException::class, static fn() => client( $w )->webhook_secret(), 'a malformed secret' );
	}
);

test(
	'Invoice::units refuses amounts beyond the money supply',
	static function (): void {
		throws( WalletException::class, static fn() => Invoice::units( array( 'a_units' => Amount::MAX_MONEY + 1, 'a' => '21000000.00000001' ), 'a' ), 'above 21,000,000 LTR' );
		throws( WalletException::class, static fn() => Invoice::units( array( 'a_units' => -1, 'a' => '0' ), 'a' ), 'negative' );
		throws( WalletException::class, static fn() => Invoice::units( array( 'a_units' => 5 ), 'a' ), 'no decimal form' );
	}
);
