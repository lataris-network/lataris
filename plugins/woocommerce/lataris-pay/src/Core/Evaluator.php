<?php
/**
 * One check of one order: read its invoice from the wallet service, read the work on top of its
 * payments when the rule needs it, and decide (PaymentPolicy). Any failure to read throws, and then
 * nothing about the order changes: a check that cannot be made is made again later, never guessed.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** Checks an order's invoice. */
final class Evaluator {

	/**
	 * Check an order. What the wallet does not see at the moment is no reason to act: while it scans
	 * the chain again (a rescan) its payments are in no block until their blocks are read once more,
	 * and "expired" is its clock alone. So a decision that takes something from the order
	 * (PaymentPolicy::needs_the_tip()) counts only when the wallet, found at its node's tip, says
	 * the same once more; until then the order keeps its last known state.
	 *
	 * @param WalletClient $wallet          The wallet service.
	 * @param int          $invoice_id      The invoice number the order recorded.
	 * @param string       $address         The invoice address the order recorded.
	 * @param int          $units           The amount the order recorded.
	 * @param string       $state           The order's plugin state.
	 * @param string       $prev_target     The standing last seen.
	 * @param string       $network         The shop's network.
	 * @param string       $level           The merchant's level (small, everyday, large).
	 * @param int          $now             The clock (Unix seconds).
	 * @param int          $first_confirmed When the plugin first found the amount in blocks from payments made in time (0: never).
	 * @param string[]     $paid_txids      The payments that paid the order, once it is paid.
	 * @param string[]     $known_txids     The invoice's payments at the last check.
	 * @return array{invoice:Invoice,target:string,need:int,decision:array{action:string,state:string,note:string},first_confirmed:int,paying:string[]}
	 * @throws WalletException When the wallet service gives no usable answer.
	 */
	public static function check( WalletClient $wallet, int $invoice_id, string $address, int $units, string $state, string $prev_target, string $network, string $level, int $now, int $first_confirmed = 0, array $paid_txids = array(), array $known_txids = array() ): array {
		$read = static fn(): array => self::evaluate( $wallet, $invoice_id, $address, $units, $state, $prev_target, $network, $level, $now, $first_confirmed, $paid_txids, $known_txids );
		$r    = $read();
		if ( PaymentPolicy::needs_the_tip( $r['decision'] ) ) {
			$wallet->require_at_tip();
			$again = $read();
			if ( $again['decision'] !== $r['decision'] || $again['target'] !== $r['target'] ) {
				throw new WalletException( WalletException::BEHIND, 'getinvoice: the invoice changed while the order was checked' );
			}
		}
		return $r;
	}

	/**
	 * One reading of an order's invoice, and what it asks for: see check().
	 *
	 * @param WalletClient $wallet          As in check().
	 * @param int          $invoice_id      As in check().
	 * @param string       $address         As in check().
	 * @param int          $units           As in check().
	 * @param string       $state           As in check().
	 * @param string       $prev_target     As in check().
	 * @param string       $network         As in check().
	 * @param string       $level           As in check().
	 * @param int          $now             As in check().
	 * @param int          $first_confirmed As in check().
	 * @param string[]     $paid_txids      As in check().
	 * @param string[]     $known_txids     As in check().
	 * @return array{invoice:Invoice,target:string,need:int,decision:array{action:string,state:string,note:string},first_confirmed:int,paying:string[]}
	 * @throws WalletException When the wallet service gives no usable answer.
	 */
	private static function evaluate( WalletClient $wallet, int $invoice_id, string $address, int $units, string $state, string $prev_target, string $network, string $level, int $now, int $first_confirmed, array $paid_txids, array $known_txids ): array {
		$invoice = $wallet->get_invoice( $invoice_id, $address, $units );
		$need    = PaymentPolicy::confirmations( $network, $level );
		$settled = null;
		$reason  = '';
		$paying  = array();
		$after   = in_array( $state, array( PaymentPolicy::PAID, PaymentPolicy::REVERSED ), true ) && array() !== $paid_txids;
		if ( $after || PaymentPolicy::PAID === $state ) {
			// Once paid, only the payments that paid the order matter: later money to the address is
			// a note for the merchant, and the one event that acts is a paying payment leaving the
			// chain (a reorganisation). Back in a block with the level's work, the order is paid again.
			$paying = $paid_txids;
			$target = self::after_paid( $wallet, $invoice, $address, $units, $state, $paid_txids, $need, PaymentPolicy::work_seconds( $network, $level ) );
			$decision = PaymentPolicy::decide( $state, $prev_target, $target );
			if ( 'none' === $decision['action'] && PaymentPolicy::PAID === $target && array() !== array_diff( $invoice->txids, $known_txids, $paid_txids ) ) {
				$decision = array(
					'action' => 'note',
					'state'  => $decision['state'],
					'note'   => 'more_money',
				);
			}
			return array(
				'invoice'         => $invoice,
				'target'          => $target,
				'need'            => $need,
				'decision'        => $decision,
				'first_confirmed' => $first_confirmed,
				'paying'          => $paying,
			);
		}
		if ( $invoice->settled() && ! $invoice->late ) {
			if ( $now < $invoice->expires && $invoice->confirmations < $need ) {
				// Before the expiry every payment came in time, so the wallet's count of the
				// confirmations of the payments that make up the amount is the plugin's: not enough.
				$settled = PaymentPolicy::SEEN;
			} elseif ( count( $invoice->txids ) > PaymentPolicy::MAX_PAYMENTS ) {
				$settled = PaymentPolicy::LATE;
				$reason  = 'too_many';
			} else {
				$txs = array();
				foreach ( $invoice->txids as $txid ) {
					$txs[] = array( 'txid' => $txid ) + $wallet->transaction( $txid, $address );
				}
				$in_blocks = 0;
				foreach ( $txs as $t ) {
					$in_blocks += 'confirmed' === $t['status'] ? $t['value'] : 0;
				}
				$set = PaymentPolicy::paying( $txs, $units, $invoice->expires );
				if ( $in_blocks < $units ) {
					// The transactions read one by one do not (or no longer) make up the amount in
					// blocks: a block came or went between the reads. Not paid; read again later.
					$settled = PaymentPolicy::SEEN;
				} elseif ( null === $set ) {
					$settled = PaymentPolicy::LATE; // The amount was completed after the expiry.
				} else {
					$first_confirmed = $first_confirmed > 0 ? $first_confirmed : $now;
					$paying          = array_column( $set, 'txid' );
					if ( $first_confirmed > $invoice->expires + PaymentPolicy::CONFIRM_GRACE ) {
						$settled = PaymentPolicy::LATE;
						$reason  = 'confirmed_late';
					} else {
						$settled = PaymentPolicy::deep_enough( $set, $need, PaymentPolicy::work_seconds( $network, $level ) ) ? PaymentPolicy::PAID : PaymentPolicy::SEEN;
					}
				}
			}
		}
		$target   = PaymentPolicy::target( $invoice, $settled );
		$decision = PaymentPolicy::decide( $state, $prev_target, $target );
		if ( '' !== $reason && 'late' === $decision['note'] ) {
			$decision['note'] = $reason;
		}
		if ( PaymentPolicy::EXPIRED === $target && PaymentPolicy::AWAITING === $decision['state'] ) {
			$target = PaymentPolicy::AWAITING; // Not settled yet: the next check decides (see decide()).
		}
		return array(
			'invoice'         => $invoice,
			'target'          => $target,
			'need'            => $need,
			'decision'        => $decision,
			'first_confirmed' => $first_confirmed,
			'paying'          => $paying,
		);
	}

	/**
	 * The standing of a paid (or paid, then reversed) order: PAID while the payments that paid it
	 * are all in blocks (and, to be paid again after a reversal, have the level's confirmations and
	 * work); otherwise the invoice's own standing, which is never PAID.
	 *
	 * @param WalletClient $wallet     The wallet service.
	 * @param Invoice      $invoice    The invoice now.
	 * @param string       $address    The invoice address.
	 * @param int          $units      The amount.
	 * @param string       $state      PAID or REVERSED.
	 * @param string[]     $paid_txids The payments that paid the order (empty: not recorded).
	 * @param int          $need       Confirmations required.
	 * @param int          $seconds    Seconds of work required.
	 * @throws WalletException When the wallet service gives no usable answer.
	 */
	private static function after_paid( WalletClient $wallet, Invoice $invoice, string $address, int $units, string $state, array $paid_txids, int $need, int $seconds ): string {
		$not_paid = PaymentPolicy::target( $invoice, PaymentPolicy::SEEN );
		$not_paid = PaymentPolicy::PAID === $not_paid ? PaymentPolicy::SEEN : $not_paid;
		if ( array() === $paid_txids ) {
			// Not recorded: the money in blocks is what the plugin can go by.
			return $invoice->confirmed() >= $units ? PaymentPolicy::PAID : $not_paid;
		}
		if ( $invoice->confirmed() < $units || array() !== array_diff( $paid_txids, $invoice->txids ) ) {
			return $not_paid; // The paying payments cannot all be in blocks.
		}
		$txs = array();
		foreach ( array_slice( $paid_txids, 0, PaymentPolicy::MAX_PAYMENTS ) as $txid ) {
			$t = array( 'txid' => $txid ) + $wallet->transaction( $txid, $address );
			if ( 'confirmed' !== $t['status'] || $t['confirmations'] < 1 ) {
				return $not_paid;
			}
			$txs[] = $t;
		}
		if ( PaymentPolicy::REVERSED === $state && ! PaymentPolicy::deep_enough( $txs, $need, $seconds ) ) {
			return $not_paid;
		}
		return PaymentPolicy::PAID;
	}
}
