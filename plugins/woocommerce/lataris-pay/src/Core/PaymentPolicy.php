<?php
/**
 * When an order counts as paid, and what the plugin does as an invoice changes.
 *
 * The rule for "paid" follows docs/EXCHANGES.md, "When to credit: count work, not blocks": an order
 * counts as paid only when ALL of these hold:
 * - the invoice's status is `paid` or `overpaid` (payments IN BLOCKS make up the amount; a payment
 *   only seen in the mempool never counts, since it can be replaced without notice);
 * - the amount is made up by payments in blocks that the wallet first saw BEFORE the invoice
 *   expired (`gettransaction`'s `time`: the wallet's own clock when the payment reached it, or the
 *   block's time when it first saw it in a block). Money that completes the amount after the
 *   expiry, whatever came before, goes to the merchant instead;
 * - the plugin first found that amount in blocks no later than an hour (CONFIRM_GRACE) after the
 *   expiry, so a payment sent in time but left unconfirmed cannot be kept as an option on the rate;
 * - the payments that make up the amount (deepest first) each have the merchant's level of the
 *   confirmation meter (ADR 0011): about a minute, ten minutes or an hour of the network's work,
 *   which is 1, 10 or 60 confirmations on main, 2, 20 or 120 on testnet, 1, 1 or 6 on regtest, and
 *   at least that many seconds of the network's work on top, which catches blocks that carry less
 *   work than usual. On regtest, where blocks are made on demand, the seconds mean nothing and are
 *   not required.
 *
 * Confirmations are never final; the level is the merchant's choice and "everyday" is the default.
 * An order the plugin marked paid is watched for a day afterwards: if a payment that paid it leaves
 * the chain (a reorganisation), the order goes on hold with a note saying not to ship. Later money
 * to a paid order's address is a note for the merchant, nothing more.
 *
 * The plugin never moves an order out of a state the merchant chose: the WordPress side applies a
 * decision's status change only while the order still has the status the plugin last set.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** The payment rule and the order state machine. */
final class PaymentPolicy {

	/** The meter's steps, in seconds of the network's work. */
	public const LEVELS = array(
		'small'    => 60,
		'everyday' => 600,
		'large'    => 3600,
	);

	/** The default level. */
	public const DEFAULT_LEVEL = 'everyday';

	/** Target seconds between blocks (SPEC §6.1; `BLOCK_SECONDS` in packages/sdk/src/confirm.ts). */
	public const BLOCK_SECONDS = array(
		'main'    => 60,
		'devnet'  => 30,
		'regtest' => 600,
	);

	/** Nothing has paid the invoice yet, and it is open. */
	public const AWAITING = 'awaiting';

	/** A payment is seen (in the mempool, or in a block with less than the required confirmations or work). */
	public const SEEN = 'seen';

	/** Every payment is in a block and together they are less than the amount. */
	public const UNDERPAID = 'underpaid';

	/** The rule for "paid" holds. */
	public const PAID = 'paid';

	/** Nothing paid it before it expired. */
	public const EXPIRED = 'expired';

	/** A payment arrived after the invoice expired (or after the order was cancelled for that). */
	public const LATE = 'late';

	/** The order was marked paid and the rule no longer holds. */
	public const REVERSED = 'reversed';

	/**
	 * Confirmations the level needs on the network: at least one, and enough blocks for its seconds.
	 *
	 * @param string $network main, devnet or regtest.
	 * @param string $level   small, everyday or large.
	 */
	public static function confirmations( string $network, string $level ): int {
		$spacing = self::BLOCK_SECONDS[ $network ] ?? 60;
		$seconds = self::LEVELS[ $level ] ?? self::LEVELS[ self::DEFAULT_LEVEL ];
		return max( 1, intdiv( $seconds + $spacing - 1, $spacing ) );
	}

	/**
	 * Seconds of the network's work the level needs on top of every payment in a block (0 on regtest).
	 *
	 * @param string $network main, devnet or regtest.
	 * @param string $level   small, everyday or large.
	 */
	public static function work_seconds( string $network, string $level ): int {
		if ( 'regtest' === $network ) {
			return 0;
		}
		return self::LEVELS[ $level ] ?? self::LEVELS[ self::DEFAULT_LEVEL ];
	}

	/** Seconds after the expiry within which the amount must be found in blocks. */
	public const CONFIRM_GRACE = 3600;

	/** Most payments to one invoice the plugin reads; beyond that the merchant decides. */
	public const MAX_PAYMENTS = 25;

	/**
	 * The payments that make up the amount: in blocks, first seen before `$expires`, deepest first
	 * (as the wallet counts confirmations), until they reach `$amount`. Null when the payments in
	 * blocks that came in time do not reach it.
	 *
	 * @param array<int,array{txid:string,status:string,confirmations:int,time:int,value:int,work:array|null}> $txs     The invoice's payments.
	 * @param int                                                                                              $amount  The amount asked for.
	 * @param int                                                                                              $expires The invoice's expiry.
	 * @return array<int,array>|null
	 */
	public static function paying( array $txs, int $amount, int $expires ): ?array {
		$in = array_values(
			array_filter(
				$txs,
				static function ( array $t ) use ( $expires ): bool {
					return 'confirmed' === $t['status'] && $t['confirmations'] > 0 && $t['time'] < $expires && $t['value'] > 0;
				}
			)
		);
		usort(
			$in,
			static function ( array $a, array $b ): int {
				return array( $b['confirmations'], $a['time'], $a['txid'] ) <=> array( $a['confirmations'], $b['time'], $b['txid'] );
			}
		);
		$sum = 0;
		$set = array();
		foreach ( $in as $t ) {
			$set[] = $t;
			$sum  += $t['value'];
			if ( $sum >= $amount ) {
				return $set;
			}
		}
		return null;
	}

	/**
	 * Whether the payments that make up the amount each have the confirmations and the work.
	 *
	 * @param array<int,array> $paying  From paying().
	 * @param int              $need    Confirmations required.
	 * @param int              $seconds Seconds of work required (0: only that they are in the active chain).
	 */
	public static function deep_enough( array $paying, int $need, int $seconds ): bool {
		foreach ( $paying as $t ) {
			if ( $t['confirmations'] < max( 1, $need ) || null === $t['work'] ) {
				return false;
			}
		}
		return self::work_ok( array_column( $paying, 'work' ), $seconds );
	}

	/**
	 * Whether every payment in a block has at least `$seconds` of work on top. A payment whose
	 * block is not in the node's active chain, or with no figure, fails. Payments not in a block
	 * yet are skipped (the status already counts only payments in blocks).
	 *
	 * @param array<int,array{status:string,available:bool,blocks_on_top:int,seconds_of_work:int|null}> $works One per txid.
	 * @param int                                                                                       $seconds Required seconds (0: only that the payments are in the active chain).
	 */
	public static function work_ok( array $works, int $seconds ): bool {
		$in_blocks = 0;
		foreach ( $works as $w ) {
			if ( 'confirmed' !== $w['status'] ) {
				continue;
			}
			if ( ! $w['available'] || $w['blocks_on_top'] < 1 ) {
				return false;
			}
			++$in_blocks;
			if ( $seconds > 0 && ( null === $w['seconds_of_work'] || $w['seconds_of_work'] < $seconds ) ) {
				return false;
			}
		}
		return $in_blocks > 0;
	}

	/**
	 * Where the invoice stands for the order now, for an invoice that is not settled, or with the
	 * standing of a settled one worked out by the caller (`$settled`: PAID, SEEN or LATE).
	 *
	 * @param Invoice     $invoice The invoice now.
	 * @param string|null $settled The standing of a paid or overpaid invoice.
	 */
	public static function target( Invoice $invoice, ?string $settled ): string {
		if ( $invoice->late && 'unpaid' !== $invoice->status && 'expired' !== $invoice->status ) {
			return self::LATE;
		}
		switch ( $invoice->status ) {
			case 'unpaid':
				return self::AWAITING;
			case 'expired':
				return self::EXPIRED;
			case 'pending':
				return self::SEEN;
			case 'underpaid':
				return self::UNDERPAID;
			default: // paid, overpaid.
				return $settled ?? self::SEEN;
		}
	}

	/**
	 * What to do when the invoice's standing moves from `$prev_target` to `$target`, with the order
	 * in plugin state `$state`. Nothing happens while the standing is unchanged, so every note is
	 * written once per change.
	 *
	 * Actions: `none`; `note` (a note only); `complete` (the order is paid); `hold` (on hold for the
	 * merchant); `cancel` (cancelled: nothing paid before the invoice expired).
	 *
	 * @param string $state       The order's plugin state.
	 * @param string $prev_target The standing last seen.
	 * @param string $target      The standing now.
	 * @return array{action:string,state:string,note:string}
	 */
	public static function decide( string $state, string $prev_target, string $target ): array {
		$none = array(
			'action' => 'none',
			'state'  => $state,
			'note'   => '',
		);
		if ( $target === $prev_target ) {
			return $none;
		}
		$do = static function ( string $action, string $new_state, string $note ): array {
			return array(
				'action' => $action,
				'state'  => $new_state,
				'note'   => $note,
			);
		};
		switch ( $state ) {
			case self::AWAITING:
			case self::SEEN:
			case self::UNDERPAID:
				switch ( $target ) {
					case self::PAID:
						return $do( 'complete', self::PAID, 'paid' );
					case self::SEEN:
						return $do( 'note', self::SEEN, self::UNDERPAID === $state ? 'topup_seen' : 'seen' );
					case self::UNDERPAID:
						return $do( 'hold', self::UNDERPAID, 'underpaid' );
					case self::AWAITING:
						return $do( 'note', self::AWAITING, 'dropped' );
					case self::LATE:
						return $do( 'hold', self::LATE, 'late' );
					case self::EXPIRED:
						// Money that was in blocks and is gone is the merchant's to look at. A payment that
						// was on its way at the last check is not given up at once: on its way into a block it
						// can be missing for a moment. The order waits again, and is cancelled when the next
						// check finds nothing either.
						if ( self::UNDERPAID === $state ) {
							return $do( 'hold', self::REVERSED, 'reversed' );
						}
						return self::SEEN === $state
							? $do( 'note', self::AWAITING, 'dropped' )
							: $do( 'cancel', self::EXPIRED, 'expired' );
				}
				return $none;

			case self::PAID:
				return self::PAID === $target ? $none : $do( 'hold', self::REVERSED, 'reversed' );

			case self::REVERSED:
				if ( self::PAID === $target ) {
					return $do( 'complete', self::PAID, 'paid_again' );
				}
				return $do( 'note', self::REVERSED, 'changed' );

			case self::EXPIRED:
				if ( self::EXPIRED === $target || self::AWAITING === $target ) {
					return $none;
				}
				return $do( 'hold', self::LATE, 'late' );

			case self::LATE:
				return $do( 'note', self::LATE, 'changed' );
		}
		return $none;
	}

	/**
	 * Whether a decision (see decide()) takes something from the order, or tells the merchant that a
	 * payment is not what it was: only a wallet that has read the whole chain can say that. That money
	 * came is true whatever else the wallet has yet to read.
	 *
	 * @param array{action:string,state:string,note:string} $decision The decision.
	 */
	public static function needs_the_tip( array $decision ): bool {
		return ! in_array( $decision['action'], array( 'none', 'complete' ), true )
			&& ! in_array( $decision['note'], array( 'seen', 'topup_seen', 'more_money' ), true );
	}
}
