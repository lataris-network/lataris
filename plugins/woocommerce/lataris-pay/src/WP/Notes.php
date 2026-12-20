<?php
/**
 * Order notes for the merchant (private notes, never shown to the customer), one complete sentence
 * or two per event. Amounts are exact LTR decimals from integer units.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

use LatarisPay\Core\Amount;
use LatarisPay\Core\Invoice;
use LatarisPay\Core\PaymentPolicy;
use LatarisPay\Core\WalletException;

defined( 'ABSPATH' ) || exit;

/** Merchant-facing order notes. */
final class Notes {

	/**
	 * Units as LTR.
	 *
	 * @param int $units Units.
	 */
	public static function ltr( int $units ): string {
		return Amount::format( max( 0, min( Amount::MAX_MONEY, $units ) ) );
	}

	/**
	 * No invoice could be made.
	 *
	 * @param WalletException $e Why.
	 */
	public static function no_invoice( WalletException $e ): string {
		switch ( $e->kind ) {
			case WalletException::UNREACHABLE:
				return __( 'No payment request was made: the wallet service could not be reached. The customer was asked to try again or choose another payment method.', 'lataris-pay' );
			case WalletException::AUTH:
				return __( 'No payment request was made: the wallet service refused the credential this plugin holds. Check the connection settings.', 'lataris-pay' );
			case WalletException::CREDENTIAL:
				return __( 'No payment request was made: the credential for the wallet service could not be read. Check the connection settings.', 'lataris-pay' );
			case WalletException::NOT_CONFIGURED:
				return __( 'No payment request was made: the connection to the wallet service is not set up.', 'lataris-pay' );
			case WalletException::RPC:
				return __( 'No payment request was made: the wallet service answered with an error. The details are in the WooCommerce log (source lataris-pay).', 'lataris-pay' );
			default:
				return __( 'No payment request was made: the wallet service gave an answer this plugin could not check. The details are in the WooCommerce log (source lataris-pay).', 'lataris-pay' );
		}
	}

	/**
	 * An invoice was made.
	 *
	 * @param Invoice $invoice Invoice.
	 */
	public static function invoice_made( Invoice $invoice ): string {
		return sprintf(
			/* translators: 1: invoice number in the wallet, 2: amount in LTR, 3: address, 4: date and time. */
			__( 'Payment request %1$d made in the wallet: %2$s LTR to %3$s, open until %4$s. The order waits on hold for the payment.', 'lataris-pay' ),
			$invoice->id,
			self::ltr( $invoice->amount ),
			$invoice->address,
			wp_date( get_option( 'date_format' ) . ' ' . get_option( 'time_format' ), $invoice->expires )
		);
	}

	/**
	 * The note of a decision.
	 *
	 * @param string  $kind    The decision's note kind.
	 * @param Invoice $invoice The invoice now.
	 * @param int     $need    Confirmations required.
	 */
	public static function decision( string $kind, Invoice $invoice, int $need ): string {
		switch ( $kind ) {
			case 'seen':
				/* translators: 1: amount in LTR, 2: number of confirmations. */
				return sprintf( __( 'A payment of %1$s LTR is seen. The order counts as paid once the payment is in a block with %2$d confirmations and the network work the settings ask for.', 'lataris-pay' ), self::ltr( $invoice->received ), $need );
			case 'topup_seen':
				/* translators: %s: amount in LTR. */
				return sprintf( __( 'A further payment is seen: %s LTR received in all, not all of it in a block yet.', 'lataris-pay' ), self::ltr( $invoice->received ) );
			case 'paid':
				/* translators: 1: amount in LTR, 2: number of confirmations, 3: transaction ids. */
				return sprintf( __( 'Paid: %1$s LTR received in blocks, with %2$d confirmations and the required network work. Transactions: %3$s.', 'lataris-pay' ), self::ltr( $invoice->confirmed() ), $invoice->confirmations, implode( ', ', $invoice->txids ) );
			case 'paid_again':
				/* translators: 1: amount in LTR, 2: number of confirmations. */
				return sprintf( __( 'The payment meets the rule for paid again: %1$s LTR in blocks, with %2$d confirmations.', 'lataris-pay' ), self::ltr( $invoice->confirmed() ), $invoice->confirmations );
			case 'underpaid':
				/* translators: 1: amount received in LTR, 2: amount asked for in LTR, 3: amount missing in LTR. */
				return sprintf( __( 'Underpaid: %1$s LTR of %2$s LTR received in blocks. The customer is asked to send the remaining %3$s LTR. Do not ship until the order is paid.', 'lataris-pay' ), self::ltr( $invoice->confirmed() ), self::ltr( $invoice->amount ), self::ltr( $invoice->amount - $invoice->confirmed() ) );
			case 'dropped':
				return __( 'The payment seen earlier is no longer seen: it was replaced or dropped before it reached a block. The order waits for payment again.', 'lataris-pay' );
			case 'expired':
				return __( 'The payment request expired without a payment in a block. The order was cancelled.', 'lataris-pay' );
			case 'late':
				/* translators: %s: amount in LTR. */
				return sprintf( __( 'Money that makes up the amount arrived after the payment request expired (%s LTR received in all). It is not counted automatically: check it in your wallet, then fulfil the order or refund the customer by hand.', 'lataris-pay' ), self::ltr( $invoice->received ) );
			case 'edited':
				/* translators: %s: amount in LTR. */
				return sprintf( __( 'The order was edited after its payment request was made: its total no longer matches the %s LTR asked for. The payment is not counted automatically: check it in your wallet and settle the difference with the customer by hand.', 'lataris-pay' ), self::ltr( $invoice->amount ) );
			case 'more_money':
				/* translators: %s: amount in LTR. */
				return sprintf( __( 'A further payment came to this paid order\'s address (%s LTR received in all). The order is unchanged; refund the extra by hand from your wallet if needed.', 'lataris-pay' ), self::ltr( $invoice->received ) );
			case 'too_many':
				/* translators: %d: number of payments. */
				return sprintf( __( 'This payment request has more than %d payments, more than this plugin reads. Check them in your wallet, then fulfil the order or refund the customer by hand.', 'lataris-pay' ), PaymentPolicy::MAX_PAYMENTS );
			case 'confirmed_late':
				return __( 'The payment was sent before the payment request expired, but reached a block more than an hour after it. Check it in your wallet, then fulfil the order or refund the customer by hand.', 'lataris-pay' );
			case 'reversed':
				/* translators: 1: the wallet's status word, 2: amount in LTR, 3: number of confirmations. */
				return sprintf( __( 'Do not ship: the payment no longer meets the rule for paid (the wallet now reports %1$s, %2$s LTR in blocks, %3$d confirmations). This can follow a reorganisation of the chain. The order is on hold until you decide.', 'lataris-pay' ), $invoice->status, self::ltr( $invoice->confirmed() ), $invoice->confirmations );
			default:
				/* translators: 1: the wallet's status word, 2: amount in LTR, 3: number of confirmations. */
				return sprintf( __( 'The payment request changed: the wallet now reports %1$s, %2$s LTR received, %3$d confirmations.', 'lataris-pay' ), $invoice->status, self::ltr( $invoice->received ), $invoice->confirmations );
		}
	}

	/** An order whose check kept failing until its watch window passed. */
	public static function closed_unchecked(): string {
		return __( 'The payment request could not be read from the wallet service, and the time this plugin watches it has passed: it is no longer checked. Check the payment in your wallet, and use "Check now" once the wallet service answers again.', 'lataris-pay' );
	}

	/**
	 * An order whose invoice is on another network than the shop's connection now.
	 *
	 * @param string $was The order's network.
	 * @param string $now The connection's network.
	 */
	public static function other_network( string $was, string $now ): string {
		/* translators: 1: the order's network, 2: the network the shop is connected to now. */
		return sprintf( __( 'This order\'s payment request is on the %1$s network, and the shop\'s wallet connection is now set to %2$s, so it is not checked. It is checked again if the connection is set back to %1$s; otherwise check the payment in that network\'s wallet.', 'lataris-pay' ), $was, $now );
	}

	/** An order that shares its payment request with another order. */
	public static function duplicate(): string {
		return __( 'Do not ship: another order holds the same payment request (an order copied with its payment details?). One payment must not pay two orders, so this order is on hold and no longer checked. Check the payment in your wallet and decide by hand.', 'lataris-pay' );
	}

	/** An order whose invoice the wallet no longer has. */
	public static function closed_missing(): string {
		return __( 'The wallet service answered several times that it no longer has this payment request under its number (for example after a wallet restore), so it is no longer checked. Check the payment in your wallet.', 'lataris-pay' );
	}

	/** Appended when the plugin would have changed the status but the merchant had changed it by hand. */
	public static function status_kept(): string {
		return __( 'The order status was left as it is, because it was changed by hand.', 'lataris-pay' );
	}

	/**
	 * An overpayment.
	 *
	 * @param Invoice $invoice Invoice.
	 */
	public static function overpaid( Invoice $invoice ): string {
		/* translators: %s: amount in LTR. */
		return sprintf( __( 'Overpaid by %s LTR. Refund the difference by hand from your wallet if needed: this plugin never sends coins.', 'lataris-pay' ), self::ltr( $invoice->confirmed() - $invoice->amount ) );
	}
}
