<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Webhook event ids already handled, so a replayed event is not acted on again. */
interface ReplayStore {

	/**
	 * Whether the event id was handled.
	 *
	 * @param string $id Event id.
	 */
	public function has( string $id ): bool;

	/**
	 * Record a handled event id for `$ttl` seconds.
	 *
	 * @param string $id  Event id.
	 * @param int    $ttl Seconds to keep it.
	 */
	public function remember( string $id, int $ttl ): void;
}
