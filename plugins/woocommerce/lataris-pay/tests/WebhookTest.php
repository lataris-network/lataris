<?php
/**
 * Webhook verification. The signature vectors take the inputs of the wallet service's own tests
 * (bins/ltr-walletd/src/webhook.rs: `hmac_sha256_known_answer`, RFC 4231 case 2, and
 * `the_signature_covers_timestamp_dot_body`: secret "ab" x 32, timestamp 1700000000, body
 * {"id":"x"}); the expected hex was computed with Python's hmac module, an implementation
 * independent of PHP's.
 *
 * @package LatarisPay
 */

use LatarisPay\Core\ReplayStore;
use LatarisPay\Core\WebhookResult;
use LatarisPay\Core\WebhookVerifier;

/** An in-memory replay store. */
final class MemoryReplays implements ReplayStore {
	/** @var array<string,int> */
	public $ids = array();
	/** {@inheritDoc} */
	public function has( string $id ): bool {
		return isset( $this->ids[ $id ] );
	}
	/** {@inheritDoc} */
	public function remember( string $id, int $ttl ): void {
		$this->ids[ $id ] = $ttl;
	}
}

const WH_SECRET = 'abababababababababababababababababababababababababababababababab';
const WH_ADDR   = 'rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz';

/**
 * A body shaped as the wallet service sends it (docs/WALLET.md, "Webhooks").
 *
 * @param string $id      Event id.
 * @param string $network Network.
 * @param string $type    Type.
 */
function wh_body( string $id = '3f9c0d1e2a4b5c6d-7-2', string $network = 'regtest', string $type = 'invoice.status' ): string {
	return json_encode(
		array(
			'id'       => $id,
			'type'     => $type,
			'created'  => 1767225600,
			'network'  => $network,
			'sequence' => 2,
			'undone'   => false,
			'meter'    => array( 'stage' => 'small', 'small' => 1, 'everyday' => 1, 'large' => 6 ),
			'previous' => array( 'status' => 'pending', 'late' => false, 'received_units' => 150000000 ),
			'invoice'  => array( 'id' => 7, 'address' => WH_ADDR, 'status' => 'paid', 'confirmations' => 1 ),
		),
		JSON_UNESCAPED_SLASHES
	);
}

/**
 * Signed headers for a body.
 *
 * @param string $body Body.
 * @param int    $ts   Timestamp.
 * @param string $id   Event id header.
 */
function wh_headers( string $body, int $ts, string $id = '3f9c0d1e2a4b5c6d-7-2' ): array {
	return array(
		'lataris-webhook-id'        => $id,
		'lataris-webhook-timestamp' => (string) $ts,
		'lataris-webhook-signature' => 'v1=' . WebhookVerifier::signature( WH_SECRET, (string) $ts, $body ),
		'lataris-webhook-attempt'   => '1',
	);
}

test(
	'webhook signatures agree with the wallet service (shared inputs, independent HMAC)',
	static function (): void {
		same( '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843', hash_hmac( 'sha256', 'what do ya want for nothing?', 'Jefe' ), 'RFC 4231 case 2' );
		same( '4ab409bbe3df2e948ccf600028e4d5375e8a698dc61e15d5b181cb44e318a263', WebhookVerifier::signature( WH_SECRET, '1700000000', '{"id":"x"}' ), 'timestamp.body' );
		same( '86f6abca56a7ba0c8ac7d707e5c2cdb6e16f84c4d0c36c78122152c495e7ea3a', WebhookVerifier::signature( WH_SECRET, '1700000001', '{"id":"x"}' ), 'another timestamp' );
		same( '253941966641544aafb78f88a1e6e01905df28a0d92eb85efe76acd82c9c7167', WebhookVerifier::signature( WH_SECRET, '1700000000', '{"id":"y"}' ), 'another body' );
		check( WebhookVerifier::secret_ok( WH_SECRET ), 'a 64-hex secret' );
		check( ! WebhookVerifier::secret_ok( strtoupper( WH_SECRET ) ), 'upper case is not what the wallet writes' );
		check( ! WebhookVerifier::secret_ok( substr( WH_SECRET, 1 ) ), '63 characters' );
	}
);

test(
	'a genuine event is accepted once; a replay is not acted on again',
	static function (): void {
		$store = new MemoryReplays();
		$v     = new WebhookVerifier( WH_SECRET, 'regtest', $store );
		$now   = 1767225600;
		$body  = wh_body();
		$r     = $v->verify( wh_headers( $body, $now ), $body, $now + 10 );
		same( WebhookResult::ACCEPT, $r->outcome, 'accepted' );
		same( 7, $r->invoice_id, 'names invoice 7' );
		same( WH_ADDR, $r->address, 'and its address' );
		$v->handled( $r->event_id );
		$again = $v->verify( wh_headers( $body, $now ), $body, $now + 20 );
		same( WebhookResult::DONE, $again->outcome, 'the same request again is not acted on' );
		same( 'duplicate', $again->reason, 'as a duplicate' );
		same( 200, $again->status, 'answered 200 so the wallet stops retrying' );
		// A retry by the wallet service: same id and body, new timestamp and signature.
		$retry = $v->verify( wh_headers( $body, $now + 100 ), $body, $now + 100 );
		same( 'duplicate', $retry->reason, 'a retry of a handled event is a duplicate too' );
		// An event that was verified but not handled (the wallet could not be read) can come again.
		$store2 = new MemoryReplays();
		$v2     = new WebhookVerifier( WH_SECRET, 'regtest', $store2 );
		same( WebhookResult::ACCEPT, $v2->verify( wh_headers( $body, $now ), $body, $now )->outcome, 'first try' );
		same( WebhookResult::ACCEPT, $v2->verify( wh_headers( $body, $now + 5 ), $body, $now + 5 )->outcome, 'retried after a failure' );
	}
);

test(
	'forged, altered, stale and malformed events are refused',
	static function (): void {
		$v    = new WebhookVerifier( WH_SECRET, 'regtest', new MemoryReplays() );
		$now  = 1767225600;
		$body = wh_body();
		$h    = wh_headers( $body, $now );

		$refused = static function ( array $headers, string $b, int $at, int $status, string $reason, string $what ) use ( $v ): void {
			$r = $v->verify( $headers, $b, $at );
			same( WebhookResult::REFUSE, $r->outcome, $what . ': refused' );
			same( $status, $r->status, $what . ': status' );
			same( $reason, $r->reason, $what . ': reason' );
		};

		$refused( array(), $body, $now, 401, 'unsigned', 'no headers' );
		$refused( array_merge( $h, array( 'lataris-webhook-signature' => 'v1=' . str_repeat( '0', 64 ) ) ), $body, $now, 401, 'bad_signature', 'a forged signature' );
		$refused( array_merge( $h, array( 'lataris-webhook-signature' => 'v1=' . WebhookVerifier::signature( str_repeat( 'cd', 32 ), (string) $now, $body ) ) ), $body, $now, 401, 'bad_signature', 'signed with another secret' );
		$refused( array_merge( $h, array( 'lataris-webhook-signature' => strtoupper( $h['lataris-webhook-signature'] ) ) ), $body, $now, 401, 'unsigned', 'upper-case hex' );
		$refused( array_merge( $h, array( 'lataris-webhook-signature' => substr( $h['lataris-webhook-signature'], 3 ) ) ), $body, $now, 401, 'unsigned', 'no v1= prefix' );
		$refused( $h, str_replace( '"paid"', '"overpaid"', $body ), $now, 401, 'bad_signature', 'an altered body' );
		$refused( $h, $body . ' ', $now, 401, 'bad_signature', 'one byte more' );
		$refused( array_merge( $h, array( 'lataris-webhook-timestamp' => (string) ( $now + 1 ) ) ), $body, $now, 401, 'bad_signature', 'another timestamp under the same signature' );
		$refused( array_merge( $h, array( 'lataris-webhook-timestamp' => $now . '.0' ) ), $body, $now, 401, 'unsigned', 'a malformed timestamp' );
		$refused( $h, $body, $now + 301, 400, 'stale', 'more than five minutes late' );
		$refused( $h, $body, $now - 301, 400, 'stale', 'more than five minutes early' );
		same( WebhookResult::ACCEPT, $v->verify( $h, $body, $now + 300 )->outcome, 'exactly five minutes is accepted' );

		$other = wh_body( '3f9c0d1e2a4b5c6d-7-2', 'main' );
		$refused( wh_headers( $other, $now ), $other, $now, 400, 'wrong_network', 'an event of another network' );
		$refused( wh_headers( $body, $now, 'other-id' ), $body, $now, 400, 'id_mismatch', 'the id header differs from the body' );
		$garbage = 'not json';
		$refused( wh_headers( $garbage, $now ), $garbage, $now, 400, 'not_json', 'a signed body that is not JSON' );
		$noinv = '{"id":"3f9c0d1e2a4b5c6d-7-2","type":"invoice.status","network":"regtest"}';
		$refused( wh_headers( $noinv, $now ), $noinv, $now, 400, 'malformed', 'no invoice' );
		$badaddr = str_replace( WH_ADDR, 'lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6', $body );
		$refused( wh_headers( $badaddr, $now ), $badaddr, $now, 400, 'malformed', 'an invoice address of another network' );
		$big = str_repeat( ' ', WebhookVerifier::MAX_BODY + 1 );
		$refused( wh_headers( $big, $now ), $big, $now, 413, 'too_large', 'a body over the limit' );

		$unknown = wh_body( '3f9c0d1e2a4b5c6d-7-3', 'regtest', 'invoice.future' );
		$r       = $v->verify( wh_headers( $unknown, $now, '3f9c0d1e2a4b5c6d-7-3' ), $unknown, $now );
		same( WebhookResult::DONE, $r->outcome, 'an unknown type is acknowledged' );
		same( 'ignored', $r->reason, 'and ignored' );

		$unset = new WebhookVerifier( '', 'regtest', new MemoryReplays() );
		same( 503, $unset->verify( $h, $body, $now )->status, 'no secret configured: 503, so the wallet retries later' );
	}
);

test(
	'the signature is compared in constant time and checked before anything else is read',
	static function (): void {
		$src = (string) file_get_contents( dirname( __DIR__ ) . '/src/Core/WebhookVerifier.php' );
		check( false !== strpos( $src, 'hash_equals( self::signature(' ), 'hash_equals compares the signature' );
		check( strpos( $src, 'hash_equals( self::signature(' ) < strpos( $src, 'json_decode' ), 'before the body is parsed' );
		check( strpos( $src, 'hash_equals( self::signature(' ) < strpos( $src, 'self::TOLERANCE' ), 'and before the timestamp is judged' );
	}
);
