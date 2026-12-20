<?php
/**
 * Checks an invoice webhook from `ltr-walletd` (docs/WALLET.md, "Webhooks") before anything in it
 * is read: the HMAC-SHA256 signature over `<timestamp>.<raw body>` (keyed with the secret's 64
 * characters as text, compared in constant time), then a timestamp within five minutes, then the
 * body's shape, network and id, then whether the id was already handled.
 *
 * What a verified event says is still not trusted: the caller reads the invoice again from the
 * wallet service and acts only on that answer. The event only says which invoice to look at.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Verification of signed webhook requests. */
final class WebhookVerifier {

	/** Largest body read (an event is one invoice; labels are at most 256 characters). */
	public const MAX_BODY = 65536;

	/** How far the timestamp may be from this server's clock, in seconds. */
	public const TOLERANCE = 300;

	/** How long a handled event id is remembered (the wallet service retries for about 20 hours). */
	public const REMEMBER = 172800;

	/** Event types this plugin knows. Others are acknowledged and ignored. */
	public const TYPES = array( 'invoice.status', 'invoice.confirmations' );

	/**
	 * The secret.
	 *
	 * @var string
	 */
	private $secret;

	/**
	 * The network the shop runs on (main, devnet, regtest).
	 *
	 * @var string
	 */
	private $network;

	/**
	 * Handled ids.
	 *
	 * @var ReplayStore
	 */
	private $replays;

	/**
	 * Set up.
	 *
	 * @param string      $secret  The 64 hex characters of `webhook.secret`.
	 * @param string      $network main, devnet or regtest.
	 * @param ReplayStore $replays Handled event ids.
	 */
	public function __construct( string $secret, string $network, ReplayStore $replays ) {
		$this->secret  = $secret;
		$this->network = $network;
		$this->replays = $replays;
	}

	/**
	 * The HMAC-SHA256 signature the wallet service sends as `v1=<hex>`.
	 *
	 * @param string $secret    The secret's 64 characters, as text.
	 * @param string $timestamp The timestamp header, as sent.
	 * @param string $body      The raw body.
	 */
	public static function signature( string $secret, string $timestamp, string $body ): string {
		return hash_hmac( 'sha256', $timestamp . '.' . $body, $secret );
	}

	/**
	 * A well-formed secret: 64 hex characters.
	 *
	 * @param string $secret The secret.
	 */
	public static function secret_ok( string $secret ): bool {
		return 1 === preg_match( '/\A[0-9a-f]{64}\z/', $secret );
	}

	/**
	 * Check one request.
	 *
	 * @param array<string,string> $headers Header values by lower-case name (`lataris-webhook-signature`, …).
	 * @param string               $body    The raw body, unparsed.
	 * @param int                  $now     This server's clock, Unix seconds.
	 * @return WebhookResult
	 */
	public function verify( array $headers, string $body, int $now ): WebhookResult {
		if ( ! self::secret_ok( $this->secret ) ) {
			return WebhookResult::refuse( 503, 'not_configured' );
		}
		if ( strlen( $body ) > self::MAX_BODY ) {
			return WebhookResult::refuse( 413, 'too_large' );
		}
		$ts  = $headers['lataris-webhook-timestamp'] ?? '';
		$sig = $headers['lataris-webhook-signature'] ?? '';
		$id  = $headers['lataris-webhook-id'] ?? '';
		if ( 1 !== preg_match( '/\A[0-9]{1,12}\z/', $ts ) || 1 !== preg_match( '/\Av1=([0-9a-f]{64})\z/', $sig, $m ) ) {
			return WebhookResult::refuse( 401, 'unsigned' );
		}
		if ( ! hash_equals( self::signature( $this->secret, $ts, $body ), $m[1] ) ) {
			return WebhookResult::refuse( 401, 'bad_signature' );
		}
		if ( abs( $now - (int) $ts ) > self::TOLERANCE ) {
			return WebhookResult::refuse( 400, 'stale' );
		}
		try {
			$event = json_decode( $body, true, 32, JSON_THROW_ON_ERROR );
		} catch ( \JsonException $e ) {
			return WebhookResult::refuse( 400, 'not_json' );
		}
		if ( ! is_array( $event ) || ! isset( $event['id'], $event['type'], $event['network'], $event['invoice'] )
			|| ! is_string( $event['id'] ) || ! is_string( $event['type'] ) || ! is_array( $event['invoice'] ) ) {
			return WebhookResult::refuse( 400, 'malformed' );
		}
		if ( 1 !== preg_match( '/\A[A-Za-z0-9._:-]{1,128}\z/', $event['id'] ) || ! hash_equals( $event['id'], $id ) ) {
			return WebhookResult::refuse( 400, 'id_mismatch' );
		}
		if ( $event['network'] !== $this->network ) {
			return WebhookResult::refuse( 400, 'wrong_network' );
		}
		if ( $this->replays->has( $event['id'] ) ) {
			return WebhookResult::done( 'duplicate', $event['id'] );
		}
		if ( ! in_array( $event['type'], self::TYPES, true ) ) {
			return WebhookResult::done( 'ignored', $event['id'] );
		}
		$invoice = $event['invoice'];
		if ( ! isset( $invoice['id'], $invoice['address'] ) || ! is_int( $invoice['id'] ) || $invoice['id'] < 1
			|| ! is_string( $invoice['address'] ) || ! Address::is_valid( $invoice['address'], $this->network ) ) {
			return WebhookResult::refuse( 400, 'malformed' );
		}
		return WebhookResult::accept( $event['id'], $invoice['id'], strtolower( $invoice['address'] ) );
	}

	/**
	 * Record that an event was handled, after its invoice was read again and acted on.
	 *
	 * @param string $id Event id.
	 */
	public function handled( string $id ): void {
		$this->replays->remember( $id, self::REMEMBER );
	}
}
