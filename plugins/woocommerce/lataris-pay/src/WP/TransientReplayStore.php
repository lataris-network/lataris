<?php
/**
 * Handled webhook event ids, kept as transients. Losing one (a cache flush) is harmless: every
 * event is acted on only through a fresh read of the invoice, and acting twice changes nothing.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\ReplayStore;

defined( 'ABSPATH' ) || exit;

/** Transient-backed replay store. */
final class TransientReplayStore implements ReplayStore {

	/**
	 * Transient name of an id.
	 *
	 * @param string $id Event id.
	 */
	private static function key( string $id ): string {
		return 'ltrpay_wh_' . hash( 'sha256', $id );
	}

	/** {@inheritDoc} */
	public function has( string $id ): bool {
		return false !== get_transient( self::key( $id ) );
	}

	/** {@inheritDoc} */
	public function remember( string $id, int $ttl ): void {
		set_transient( self::key( $id ), 1, $ttl );
	}
}
