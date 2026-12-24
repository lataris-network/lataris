<?php
/**
 * The few calls this plugin makes to the merchant's `ltr-walletd` (JSON-RPC 2.0 over HTTP with
 * Basic auth, docs/WALLET.md "API"): it creates and reads invoices and reads what it needs to judge
 * them. It never calls a method that sends, signs, unlocks or reveals anything: the list of methods
 * it can call is fixed here (ALLOWED) and every other name is refused before a request is made.
 *
 * Requests: named parameters, amounts as decimal strings of LTR (a bare number would mean whole
 * LTR), `Content-Type: application/json`, no `Origin` header (the wallet service refuses requests
 * that carry another site's), no redirects. Answers are checked before use.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** A minimal, read-and-invoice-only client for the wallet service. */
final class WalletClient {

	/** The only methods this plugin ever calls. */
	public const ALLOWED = array( 'getwalletinfo', 'createinvoice', 'getinvoice', 'gettransaction', 'getwebhookinfo', 'getwebhooksecret' );

	/** Seconds to wait for an answer. */
	public const TIMEOUT = 15;

	/**
	 * Wallet service URL.
	 *
	 * @var string
	 */
	private $url;

	/**
	 * Returns `user:password` for Basic auth (read each time: the cookie changes when the service restarts).
	 *
	 * @var callable():string
	 */
	private $credential;

	/**
	 * HTTP.
	 *
	 * @var Transport
	 */
	private $transport;

	/**
	 * The shop's network.
	 *
	 * @var string
	 */
	private $network;

	/**
	 * Next request id.
	 *
	 * @var int
	 */
	private $next_id = 1;

	/**
	 * Set up.
	 *
	 * @param string    $url        The wallet service URL (checked with WalletUrl).
	 * @param callable  $credential Returns `user:password`; throws WalletException (CREDENTIAL) when it cannot.
	 * @param Transport $transport  HTTP.
	 * @param string    $network    main, devnet or regtest.
	 */
	public function __construct( string $url, callable $credential, Transport $transport, string $network ) {
		$this->url        = $url;
		$this->credential = $credential;
		$this->transport  = $transport;
		$this->network    = $network;
	}

	/**
	 * The JSON body of one call.
	 *
	 * @param int                 $id     Request id.
	 * @param string              $method Method.
	 * @param array<string,mixed> $params Named parameters.
	 * @throws WalletException When the method is not one this plugin may call.
	 */
	public static function request_body( int $id, string $method, array $params ): string {
		if ( ! in_array( $method, self::ALLOWED, true ) ) {
			throw new WalletException( WalletException::NOT_CONFIGURED, 'refused to call ' . $method . ': not a method this plugin uses' );
		}
		foreach ( $params as $v ) {
			if ( is_float( $v ) ) {
				throw new WalletException( WalletException::NOT_CONFIGURED, 'refused to send a floating-point number' );
			}
		}
		$json = json_encode( // phpcs:ignore WordPress.WP.AlternativeFunctions.json_encode_json_encode -- runs outside WordPress in the tests.
			array(
				'jsonrpc' => '2.0',
				'id'      => $id,
				'method'  => $method,
				'params'  => (object) $params,
			),
			JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE
		);
		if ( false === $json ) {
			throw new WalletException( WalletException::NOT_CONFIGURED, 'a parameter cannot be written as JSON' );
		}
		return $json;
	}

	/**
	 * Call `$method` and return its result.
	 *
	 * @param string              $method Method (one of ALLOWED).
	 * @param array<string,mixed> $params Named parameters.
	 * @return mixed
	 * @throws WalletException When there is no usable answer.
	 */
	public function call( string $method, array $params = array() ) {
		$id   = $this->next_id++;
		$body = self::request_body( $id, $method, $params );
		$cred = ( $this->credential )();
		if ( '' === $cred || false === strpos( $cred, ':' ) ) {
			throw new WalletException( WalletException::CREDENTIAL, 'no wallet credential is set' );
		}
		$answer = $this->transport->post(
			$this->url,
			array(
				'Content-Type'  => 'application/json',
				'Accept'        => 'application/json',
				'Authorization' => 'Basic ' . base64_encode( $cred ), // phpcs:ignore WordPress.PHP.DiscouragedPHPFunctions.obfuscation_base64_encode -- HTTP Basic auth.
			),
			$body,
			self::TIMEOUT
		);
		return self::read_response( $answer['status'], $answer['body'], $id, $method );
	}

	/**
	 * Check one HTTP answer and return the JSON-RPC result.
	 *
	 * @param int    $status HTTP status.
	 * @param string $body   Body.
	 * @param int    $id     The request id.
	 * @param string $method The method, for messages.
	 * @return mixed
	 * @throws WalletException When there is no usable result.
	 */
	public static function read_response( int $status, string $body, int $id, string $method ) {
		if ( 401 === $status ) {
			throw new WalletException( WalletException::AUTH, $method . ': the wallet service refused the credential (401)' );
		}
		if ( 200 !== $status ) {
			throw new WalletException( WalletException::HTTP, $method . ': HTTP ' . $status . ' from the wallet service' );
		}
		try {
			$r = json_decode( $body, true, 64, JSON_THROW_ON_ERROR );
		} catch ( \JsonException $e ) {
			throw new WalletException( WalletException::RESPONSE, $method . ': the answer is not JSON' );
		}
		if ( ! is_array( $r ) || ! array_key_exists( 'id', $r ) || $r['id'] !== $id ) {
			throw new WalletException( WalletException::RESPONSE, $method . ': the answer is not for this request' );
		}
		if ( isset( $r['error'] ) ) {
			$e = $r['error'];
			if ( ! is_array( $e ) || ! isset( $e['code'], $e['message'] ) || ! is_int( $e['code'] ) || ! is_string( $e['message'] ) ) {
				throw new WalletException( WalletException::RESPONSE, $method . ': malformed error' );
			}
			throw new WalletException( WalletException::RPC, $method . ': ' . substr( $e['message'], 0, 300 ), $e['code'] );
		}
		if ( ! array_key_exists( 'result', $r ) ) {
			throw new WalletException( WalletException::RESPONSE, $method . ': neither a result nor an error' );
		}
		return $r['result'];
	}

	/**
	 * `getwalletinfo`: `network`, `loaded`, `kind`, `locked`, and the rest as given.
	 *
	 * @return array<string,mixed>
	 * @throws WalletException When there is no usable answer.
	 */
	public function wallet_info(): array {
		$r = $this->call( 'getwalletinfo' );
		if ( ! is_array( $r ) || ! isset( $r['network'], $r['loaded'] ) || ! is_string( $r['network'] ) || ! is_bool( $r['loaded'] ) ) {
			throw new WalletException( WalletException::RESPONSE, 'getwalletinfo: unexpected answer' );
		}
		return $r;
	}

	/**
	 * Require that the wallet sees the chain now: its last sync went well, it is at its node's tip,
	 * and no scan is under way. Until then an invoice it calls unpaid may have been paid.
	 *
	 * @throws WalletException When it does not, or there is no usable answer.
	 */
	public function require_at_tip(): void {
		$r      = $this->wallet_info();
		$synced = $r['synced_height'] ?? null;
		$node   = $r['node_height'] ?? null;
		if ( true !== $r['loaded'] || null !== ( $r['sync_error'] ?? null ) || ! is_int( $synced ) || ! is_int( $node ) || $synced < $node
			|| true === ( $r['rescanning'] ?? false ) || true === ( $r['restore_scanning'] ?? false ) ) {
			throw new WalletException( WalletException::BEHIND, 'getwalletinfo: the wallet does not follow its node at the moment' );
		}
	}

	/**
	 * `createinvoice` for exactly `$units`, checked: the invoice asks for that amount on a valid
	 * address of this network and nothing has paid it yet.
	 *
	 * @param int    $units      Units, at least the dust limit.
	 * @param string $label      Label (shown to the payer, labels the address in the wallet).
	 * @param int    $expires_in Seconds.
	 * @return Invoice
	 * @throws WalletException When there is no usable answer.
	 */
	public function create_invoice( int $units, string $label, int $expires_in ): Invoice {
		if ( $units < Amount::DUST_LIMIT || $units > Amount::MAX_MONEY ) {
			throw new WalletException( WalletException::NOT_CONFIGURED, 'createinvoice: the amount is out of range' );
		}
		$params = array(
			'amount'     => Amount::format( $units ),
			'expires_in' => $expires_in,
		);
		if ( '' !== $label ) {
			$params['label'] = $label;
		}
		$invoice = Invoice::from_result( $this->call( 'createinvoice', $params ), $this->network );
		if ( $invoice->amount !== $units ) {
			throw new WalletException( WalletException::RESPONSE, 'createinvoice: the invoice asks for another amount' );
		}
		if ( 'unpaid' !== $invoice->status || 0 !== $invoice->received ) {
			throw new WalletException( WalletException::RESPONSE, 'createinvoice: a new invoice is already paid' );
		}
		return $invoice;
	}

	/**
	 * `getinvoice`, checked, and required to be the invoice the order recorded: the same number,
	 * address and amount. Invoice numbers start again from 1 after a wallet restore, so the number
	 * alone could name another invoice.
	 *
	 * @param int    $id      Invoice number.
	 * @param string $address The address the order recorded.
	 * @param int    $units   The amount the order recorded.
	 * @return Invoice
	 * @throws WalletException When there is no usable answer or it is another invoice.
	 */
	public function get_invoice( int $id, string $address, int $units ): Invoice {
		$invoice = Invoice::from_result( $this->call( 'getinvoice', array( 'id' => $id ) ), $this->network );
		if ( $invoice->id !== $id || $invoice->address !== $address || $invoice->amount !== $units ) {
			throw new WalletException( WalletException::RESPONSE, 'getinvoice: the wallet holds another invoice under this number' );
		}
		return $invoice;
	}

	/**
	 * `gettransaction`, as far as an invoice needs it: whether the payment is in a block and how
	 * deep, when the wallet first saw it, what it paid to `$address`, and the work on top of it.
	 *
	 * `time` is the wallet's own record of when it first saw the transaction: its clock when the
	 * transaction reached it through the mempool, or the block's time when it first saw it in a
	 * block. `work` is what `gettransactionwork` gives, null when the node could not answer.
	 *
	 * @param string $txid    Transaction id.
	 * @param string $address The invoice's address.
	 * @return array{status:string,confirmations:int,time:int,value:int,work:array{status:string,available:bool,blocks_on_top:int,seconds_of_work:int|null}|null}
	 * @throws WalletException When there is no usable answer, or a payment in a block has no work figures.
	 */
	public function transaction( string $txid, string $address ): array {
		if ( 1 !== preg_match( '/\A[0-9a-f]{64}\z/', $txid ) ) {
			throw new WalletException( WalletException::NOT_CONFIGURED, 'gettransaction: not a txid' );
		}
		$r = $this->call( 'gettransaction', array( 'txid' => $txid ) );
		if ( ! is_array( $r ) || ! isset( $r['status'], $r['confirmations'], $r['time'], $r['decoded'] ) || ! in_array( $r['status'], array( 'confirmed', 'pending', 'dropped' ), true )
			|| ! is_int( $r['confirmations'] ) || $r['confirmations'] < 0 || ! is_int( $r['time'] ) || $r['time'] < 0
			|| ( 'confirmed' === $r['status'] ) !== ( $r['confirmations'] > 0 )
			|| ( isset( $r['txid'] ) && $r['txid'] !== $txid ) || ! is_array( $r['decoded'] ) || ! isset( $r['decoded']['vout'] ) || ! is_array( $r['decoded']['vout'] ) ) {
			throw new WalletException( WalletException::RESPONSE, 'gettransaction: unexpected answer' );
		}
		$value = 0;
		foreach ( $r['decoded']['vout'] as $out ) {
			if ( ! is_array( $out ) || ! isset( $out['value_units'] ) || ! is_int( $out['value_units'] ) || $out['value_units'] < 0 || $out['value_units'] > Amount::MAX_MONEY ) {
				throw new WalletException( WalletException::RESPONSE, 'gettransaction: unexpected output' );
			}
			$to = $out['lock']['address'] ?? null;
			if ( is_string( $to ) && strtolower( $to ) === $address ) {
				$value += $out['value_units'];
				if ( $value > Amount::MAX_MONEY ) {
					throw new WalletException( WalletException::RESPONSE, 'gettransaction: outputs beyond the money supply' );
				}
			}
		}
		$work = null;
		if ( null !== ( $r['work'] ?? null ) ) {
			$w = $r['work'];
			if ( ! is_array( $w ) || ! isset( $w['status'], $w['available'] ) || ! is_string( $w['status'] ) || ! is_bool( $w['available'] ) ) {
				throw new WalletException( WalletException::RESPONSE, 'gettransaction: unexpected work' );
			}
			$blocks  = $w['blocks_on_top'] ?? 0;
			$seconds = $w['seconds_of_work'] ?? null;
			if ( ! is_int( $blocks ) || $blocks < 0 || ( null !== $seconds && ( ! is_int( $seconds ) || $seconds < 0 ) ) ) {
				throw new WalletException( WalletException::RESPONSE, 'gettransaction: unexpected work figures' );
			}
			$work = array(
				'status'          => $w['status'],
				'available'       => $w['available'],
				'blocks_on_top'   => $blocks,
				'seconds_of_work' => $seconds,
			);
		} elseif ( 'confirmed' === $r['status'] ) {
			throw new WalletException( WalletException::UNREACHABLE, 'gettransaction: the node did not answer for the work on top of a payment' );
		}
		return array(
			'status'        => $r['status'],
			'confirmations' => $r['confirmations'],
			'time'          => $r['time'],
			'value'         => $value,
			'work'          => $work,
		);
	}

	/**
	 * `getwebhookinfo`: whether webhooks are on and where they go (scheme, host and port only).
	 *
	 * @return array<string,mixed>
	 * @throws WalletException When there is no usable answer.
	 */
	public function webhook_info(): array {
		$r = $this->call( 'getwebhookinfo' );
		if ( ! is_array( $r ) || ! isset( $r['enabled'] ) || ! is_bool( $r['enabled'] ) ) {
			throw new WalletException( WalletException::RESPONSE, 'getwebhookinfo: unexpected answer' );
		}
		return $r;
	}

	/**
	 * `getwebhooksecret`: the webhook signing secret, checked to be 64 hex characters.
	 *
	 * @throws WalletException When there is no usable answer.
	 */
	public function webhook_secret(): string {
		$r = $this->call( 'getwebhooksecret' );
		if ( ! is_array( $r ) || ! isset( $r['secret'] ) || ! is_string( $r['secret'] ) || ! WebhookVerifier::secret_ok( $r['secret'] ) ) {
			throw new WalletException( WalletException::RESPONSE, 'getwebhooksecret: unexpected answer' );
		}
		return $r['secret'];
	}
}

