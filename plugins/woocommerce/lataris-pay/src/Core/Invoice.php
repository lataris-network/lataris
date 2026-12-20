<?php
/**
 * An invoice as the wallet service reports it (`createinvoice`, `getinvoice`; docs/WALLET.md,
 * "Payment requests"), checked field by field as `readInvoice` in packages/sdk does: every
 * amount's two forms agree, the address is valid for the shop's network, and the payment link pays
 * exactly this address and amount, so a customer can never be shown a link that asks for something
 * else. A changed or broken answer is refused, never guessed at.
 *
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** A checked invoice. */
final class Invoice {

	/** Every status the wallet service reports. */
	public const STATES = array( 'unpaid', 'pending', 'paid', 'underpaid', 'overpaid', 'expired' );

	/**
	 * Its number in the wallet (from 1; numbers start again after a restore).
	 *
	 * @var int
	 */
	public $id;

	/**
	 * Canonical address handed out for this invoice alone.
	 *
	 * @var string
	 */
	public $address;

	/**
	 * The canonical `lataris:` link.
	 *
	 * @var string
	 */
	public $uri;

	/**
	 * The amount asked for, in units.
	 *
	 * @var int
	 */
	public $amount;

	/**
	 * Unix seconds.
	 *
	 * @var int
	 */
	public $created;

	/**
	 * Unix seconds: from this second an unpaid invoice is expired.
	 *
	 * @var int
	 */
	public $expires;

	/**
	 * One of STATES.
	 *
	 * @var string
	 */
	public $status;

	/**
	 * Something paid it, and every payment was first seen at or after `expires`.
	 *
	 * @var bool
	 */
	public $late;

	/**
	 * For paid and overpaid, the fewest confirmations among the deepest payments that make up the
	 * amount; for underpaid, the fewest of all; otherwise 0. Never final.
	 *
	 * @var int
	 */
	public $confirmations;

	/**
	 * Everything paid to the address by transactions in the active chain or the mempool, in units.
	 *
	 * @var int
	 */
	public $received;

	/**
	 * The part of `received` not in a block yet, in units.
	 *
	 * @var int
	 */
	public $unconfirmed;

	/**
	 * The paying transactions.
	 *
	 * @var string[]
	 */
	public $txids;

	/**
	 * Read and check an invoice from the wallet service's answer.
	 *
	 * @param mixed  $value   The decoded JSON result.
	 * @param string $network The shop's network (main, devnet, regtest).
	 * @return self
	 * @throws WalletException With kind RESPONSE when anything is missing or inconsistent.
	 */
	public static function from_result( $value, string $network ): self {
		if ( ! is_array( $value ) ) {
			throw self::bad( 'expected an object' );
		}
		$i = new self();

		$i->id = self::int( $value, 'id' );
		if ( $i->id < 1 ) {
			throw self::bad( 'id is not an invoice number' );
		}
		$i->uri           = self::str( $value, 'uri' );
		$i->amount        = self::units( $value, 'amount' );
		$i->created       = self::int( $value, 'created' );
		$i->expires       = self::int( $value, 'expires' );
		$i->confirmations = self::int( $value, 'confirmations' );
		$i->received      = self::units( $value, 'received' );
		$i->unconfirmed   = self::units( $value, 'unconfirmed' );

		$status = self::str( $value, 'status' );
		if ( ! in_array( $status, self::STATES, true ) ) {
			throw self::bad( 'unknown status' );
		}
		$i->status = $status;

		if ( ! isset( $value['late'] ) || ! is_bool( $value['late'] ) ) {
			throw self::bad( 'late is not true or false' );
		}
		$i->late = $value['late'];

		if ( ! isset( $value['txids'] ) || ! is_array( $value['txids'] ) || ! array_is_list( $value['txids'] ) ) {
			throw self::bad( 'txids is not a list' );
		}
		foreach ( $value['txids'] as $t ) {
			if ( ! is_string( $t ) || 1 !== preg_match( '/\A[0-9a-f]{64}\z/', $t ) ) {
				throw self::bad( 'a txid is not 64 hex digits' );
			}
		}
		$i->txids = $value['txids'];

		try {
			$i->address = Address::parse( self::str( $value, 'address' ), $network );
		} catch ( AddressException $e ) {
			throw self::bad( 'its address is not a valid receive address for ' . $network );
		}
		try {
			$asked = PaymentUri::parse( $i->uri, $network );
		} catch ( PaymentUriException $e ) {
			throw self::bad( 'its payment link is not valid (' . $e->getMessage() . ')' );
		}
		if ( $asked['address'] !== $i->address || ( $asked['amount'] ?? null ) !== $i->amount ) {
			throw self::bad( 'its payment link does not ask for its address and amount' );
		}
		if ( $i->amount < Amount::DUST_LIMIT ) {
			throw self::bad( 'the amount is below the dust limit' );
		}
		if ( $i->unconfirmed > $i->received ) {
			throw self::bad( 'more unconfirmed than received' );
		}
		if ( $i->expires <= $i->created ) {
			throw self::bad( 'it expires before it was made' );
		}
		return $i;
	}

	/** The part of `received` that is in blocks, in units. */
	public function confirmed(): int {
		return $this->received - $this->unconfirmed;
	}

	/** Whether payments in blocks make up the amount (paid or overpaid). */
	public function settled(): bool {
		return 'paid' === $this->status || 'overpaid' === $this->status;
	}

	/**
	 * A RESPONSE error.
	 *
	 * @param string $why What is wrong.
	 */
	private static function bad( string $why ): WalletException {
		return new WalletException( WalletException::RESPONSE, 'invoice: ' . $why );
	}

	/**
	 * A non-negative integer field.
	 *
	 * @param array<string,mixed> $o   Object.
	 * @param string              $key Field.
	 */
	private static function int( array $o, string $key ): int {
		if ( ! isset( $o[ $key ] ) || ! is_int( $o[ $key ] ) || $o[ $key ] < 0 ) {
			throw self::bad( $key . ' is not a whole number' );
		}
		return $o[ $key ];
	}

	/**
	 * A text field.
	 *
	 * @param array<string,mixed> $o   Object.
	 * @param string              $key Field.
	 */
	private static function str( array $o, string $key ): string {
		if ( ! isset( $o[ $key ] ) || ! is_string( $o[ $key ] ) ) {
			throw self::bad( $key . ' is not text' );
		}
		return $o[ $key ];
	}

	/**
	 * An amount given twice, `<key>_units` (integer) and `<key>` (decimal string); both must agree.
	 *
	 * @param array<string,mixed> $o   Object.
	 * @param string              $key Field.
	 */
	public static function units( array $o, string $key ): int {
		$n = $o[ $key . '_units' ] ?? null;
		if ( ! is_int( $n ) || $n < 0 || $n > Amount::MAX_MONEY ) {
			throw self::bad( $key . '_units is not a whole number of units' );
		}
		$text = $o[ $key ] ?? null;
		if ( ! is_string( $text ) ) {
			throw self::bad( $key . ' is not a decimal string' );
		}
		try {
			$from_text = Amount::parse( $text );
		} catch ( AmountException $e ) {
			throw self::bad( $key . ' is not a decimal of LTR' );
		}
		if ( $from_text !== $n ) {
			throw self::bad( $key . ' and ' . $key . '_units disagree' );
		}
		return $n;
	}
}
