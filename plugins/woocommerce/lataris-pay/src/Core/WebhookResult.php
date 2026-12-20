<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** What WebhookVerifier decided about one request. */
final class WebhookResult {

	/** The request is authentic and new: read the invoice again and act on that. */
	public const ACCEPT = 'accept';

	/** Answer with `status` and do nothing. */
	public const REFUSE = 'refuse';

	/** Authentic, but nothing to do (a duplicate or an unknown event type): answer 200. */
	public const DONE = 'done';

	/**
	 * One of the constants above.
	 *
	 * @var string
	 */
	public $outcome;

	/**
	 * HTTP status to answer.
	 *
	 * @var int
	 */
	public $status;

	/**
	 * Machine-readable reason.
	 *
	 * @var string
	 */
	public $reason;

	/**
	 * The event id (authentic requests only).
	 *
	 * @var string
	 */
	public $event_id = '';

	/**
	 * The invoice number the event names (accepted requests only).
	 *
	 * @var int
	 */
	public $invoice_id = 0;

	/**
	 * The invoice address the event names (accepted requests only).
	 *
	 * @var string
	 */
	public $address = '';

	/**
	 * Set up.
	 *
	 * @param string $outcome Outcome.
	 * @param int    $status  HTTP status.
	 * @param string $reason  Reason.
	 */
	private function __construct( string $outcome, int $status, string $reason ) {
		$this->outcome = $outcome;
		$this->status  = $status;
		$this->reason  = $reason;
	}

	/**
	 * A refusal.
	 *
	 * @param int    $status HTTP status.
	 * @param string $reason Reason.
	 */
	public static function refuse( int $status, string $reason ): self {
		return new self( self::REFUSE, $status, $reason );
	}

	/**
	 * Authentic, nothing to do.
	 *
	 * @param string $reason   Reason.
	 * @param string $event_id Event id.
	 */
	public static function done( string $reason, string $event_id ): self {
		$r           = new self( self::DONE, 200, $reason );
		$r->event_id = $event_id;
		return $r;
	}

	/**
	 * Authentic and new.
	 *
	 * @param string $event_id   Event id.
	 * @param int    $invoice_id Invoice number.
	 * @param string $address    Invoice address.
	 */
	public static function accept( string $event_id, int $invoice_id, string $address ): self {
		$r             = new self( self::ACCEPT, 200, 'accepted' );
		$r->event_id   = $event_id;
		$r->invoice_id = $invoice_id;
		$r->address    = $address;
		return $r;
	}
}
