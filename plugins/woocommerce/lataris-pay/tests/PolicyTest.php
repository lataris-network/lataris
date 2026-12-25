<?php
/**
 * When an order counts as paid, and the order's path through every case the plugin must handle:
 * exact payment, underpayment, overpayment, payment after expiry, two payments, a payment that
 * leaves the chain after it was seen, a wallet service that cannot be read.
 *
 * Each scenario feeds the invoice, as a stand-in wallet service reports it, through Evaluator (the
 * same code the plugin runs on a webhook and on its scheduled check) and keeps the order's state
 * as the plugin does.
 *
 * @package LatarisPay
 */

use LatarisPay\Core\Address;
use LatarisPay\Core\Evaluator;
use LatarisPay\Core\PaymentPolicy as P;
use LatarisPay\Core\WalletException;

/** The main network's version of the test address. */
const M_ADDR = 'lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6';

/** An order as the plugin keeps it, driven through checks. */
final class Order {
	/** @var string */
	public $state = P::AWAITING;
	/** @var string */
	public $target = P::AWAITING;
	/** @var string[] */
	public $log = array();
	/** @var string */
	public $network;
	/** @var string */
	public $level;
	/** @var string */
	public $address;
	/** @var int When the plugin first found the amount in blocks. */
	public $first_confirmed = 0;
	/** @var string[] The payments that paid the order. */
	public $paid = array();
	/** @var string[] The payments seen at the last check. */
	public $known = array();
	/**
	 * @param string $network Network.
	 * @param string $level   Level.
	 */
	public function __construct( string $network = 'main', string $level = 'everyday' ) {
		$this->network = $network;
		$this->level   = $level;
		$this->address = 'main' === $network ? M_ADDR : W_ADDR;
	}
	/**
	 * One check against an invoice (and work answers, one per txid, when the rule asks for them).
	 *
	 * @param array<string,mixed> $invoice Invoice overrides (see inv()).
	 * @param array<int,mixed>    $works   work() answers for gettransaction, in txid order.
	 * @param int|null            $now     The clock (default: two minutes after the invoice was made, before it expires).
	 * @return string The action taken.
	 */
	public function check( array $invoice, array $works = array(), ?int $now = null ): string {
		$w = new FakeWallet();
		$w->at_tip = true;
		$invoice['address'] = $this->address;
		$invoice['network'] = $this->network;
		$raw                = inv( $invoice );
		$w->result( $raw );
		foreach ( $works as $work ) {
			$w->result( $work );
		}
		$c = new \LatarisPay\Core\WalletClient( 'http://127.0.0.1:47334/', static fn() => '__cookie__:ab', $w, $this->network );
		$r = Evaluator::check( $c, 7, $this->address, 150000000, $this->state, $this->target, $this->network, $this->level, $now ?? 1767225720, $this->first_confirmed, $this->paid, $this->known );
		$this->first_confirmed = $r['first_confirmed'] ?? 0;
		if ( P::PAID === $r['decision']['state'] && array() !== ( $r['paying'] ?? array() ) ) {
			$this->paid = $r['paying'];
		}
		$this->known = $raw['txids'];
		$this->state  = $r['decision']['state'];
		$this->target = $r['target'];
		if ( 'none' !== $r['decision']['action'] ) {
			$this->log[] = $r['decision']['action'] . ':' . $r['decision']['note'];
		}
		check( count( $w->answers ) === 0, 'every queued answer was asked for (works given: ' . count( $works ) . ')' );
		return $r['decision']['action'];
	}
}

/**
 * A gettransactionwork answer.
 *
 * @param int      $blocks  Blocks on top.
 * @param int|null $seconds Seconds of work.
 */
function work( int $blocks, ?int $seconds, bool $available = true, string $status = 'confirmed', array $tx = array() ): array {
	return array( 'status' => $status, 'available' => $available, 'blocks_on_top' => $blocks, 'seconds_of_work' => $seconds, '_tx' => $tx );
}

/** A paid invoice: 1.5 LTR in one payment with `$conf` confirmations. */
function paid( int $conf, array $more = array() ): array {
	return array_merge( array( 'status' => 'paid', 'received' => 150000000, 'confirmations' => $conf, 'txids' => array( W_TX1 ) ), $more );
}

test(
	'the meter levels, by network, as the wallet service and docs/EXCHANGES.md give them',
	static function (): void {
		$expect = array(
			'main'    => array( 1, 10, 60 ),
			'devnet'  => array( 2, 20, 120 ),
			'regtest' => array( 1, 1, 6 ),
		);
		foreach ( $expect as $net => $counts ) {
			same( $counts, array( P::confirmations( $net, 'small' ), P::confirmations( $net, 'everyday' ), P::confirmations( $net, 'large' ) ), $net );
		}
		same( 600, P::work_seconds( 'main', 'everyday' ), 'ten minutes of work on main' );
		same( 3600, P::work_seconds( 'devnet', 'large' ), 'an hour on testnet' );
		same( 0, P::work_seconds( 'regtest', 'large' ), 'none on regtest' );
		same( 'everyday', P::DEFAULT_LEVEL, 'the default is everyday' );
		same( 10, P::confirmations( 'main', 'nonsense' ), 'an unknown level falls back to the default' );
	}
);

test(
	'exact payment: seen, then confirmations, then work; paid only when all hold',
	static function (): void {
		$o = new Order();
		same( 'none', $o->check( array( 'status' => 'unpaid' ) ), 'nothing yet' );
		same( 'note', $o->check( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ), 'seen in the mempool' );
		same( P::SEEN, $o->state, 'seen, not paid' );
		same( 'none', $o->check( paid( 1 ) ), 'one confirmation: not enough for everyday on main' );
		same( 'none', $o->check( paid( 9 ) ), 'nine' );
		// Ten confirmations, but the blocks carry little work: not yet.
		same( 'none', $o->check( paid( 10 ), array( work( 10, 420 ) ) ), 'ten confirmations, 420 s of work' );
		same( P::SEEN, $o->state, 'still not paid' );
		same( 'none', $o->check( paid( 11 ), array( work( 11, null ) ) ), 'no rate: not paid' );
		same( 'complete', $o->check( paid( 12 ), array( work( 12, 720 ) ) ), 'twelve confirmations and 720 s of work' );
		same( P::PAID, $o->state, 'paid' );
		same( 'none', $o->check( paid( 30 ), array( work( 30, 1800 ) ) ), 'completion happens once' );
		same( array( 'note:seen', 'complete:paid' ), $o->log, 'one note per change' );
	}
);

test(
	'a payment in the mempool never counts, whatever the confirmations field says',
	static function (): void {
		$o = new Order( 'regtest', 'small' );
		same( 'note', $o->check( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'confirmations' => 99, 'txids' => array( W_TX1 ) ) ), 'pending' );
		check( P::PAID !== $o->state, 'not paid' );
		// A wallet answer claiming paid while its only payment is not in a block: the work check finds no payment in a block.
		same( 'none', $o->check( paid( 1 ), array( work( 0, 0, true, 'pending' ) ) ), 'claimed paid with nothing in a block' );
		check( P::PAID !== $o->state, 'still not paid' );
		same( 'complete', $o->check( paid( 1 ), array( work( 1, 3 ) ) ), 'in a block: paid on regtest (work not required there)' );
	}
);

test(
	'underpayment: on hold with the rest asked for; a top-up then completes it',
	static function (): void {
		$o = new Order( 'regtest' );
		same( 'note', $o->check( array( 'status' => 'pending', 'received' => 100000000, 'unconfirmed' => 100000000, 'txids' => array( W_TX1 ) ) ), 'part seen' );
		same( 'hold', $o->check( array( 'status' => 'underpaid', 'received' => 100000000, 'confirmations' => 1, 'txids' => array( W_TX1 ) ) ), 'underpaid in a block' );
		same( P::UNDERPAID, $o->state, 'underpaid' );
		same( 'note', $o->check( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 50000000, 'txids' => array( W_TX1, W_TX2 ) ) ), 'top-up seen' );
		same( 'complete', $o->check( paid( 1, array( 'txids' => array( W_TX1, W_TX2 ) ) ), array( work( 2, 0 ), work( 1, 0 ) ) ), 'two payments together make it paid' );
		same( array( 'note:seen', 'hold:underpaid', 'note:topup_seen', 'complete:paid' ), $o->log, 'path' );
	}
);

test(
	'overpayment and two full payments complete the order (the difference is the merchant\'s to refund)',
	static function (): void {
		$o = new Order( 'regtest' );
		same( 'complete', $o->check( array( 'status' => 'overpaid', 'received' => 300000000, 'confirmations' => 1, 'txids' => array( W_TX1, W_TX2 ) ), array( work( 1, 0 ), work( 1, 0 ) ) ), 'two full payments' );
		same( P::PAID, $o->state, 'paid' );
		// An extra payment arriving after completion, still in the mempool, changes nothing.
		same( 'none', $o->check( array( 'status' => 'paid', 'received' => 300000000, 'unconfirmed' => 150000000, 'confirmations' => 2, 'txids' => array( W_TX1, W_TX2 ) ), array( work( 2, 0 ) ) ), 'an extra payment in the mempool: only the paying one is read' );
	}
);

test(
	'every payment in a block must carry the work, not only the first',
	static function (): void {
		$o = new Order();
		same( 'note', $o->check( paid( 12, array( 'txids' => array( W_TX1, W_TX2 ) ) ), array( work( 40, 2400 ), work( 12, 300 ) ) ), 'the second payment is shallow: seen, not paid' );
		check( P::PAID !== $o->state, 'not paid' );
		same( 'none', $o->check( paid( 12, array( 'txids' => array( W_TX1, W_TX2 ) ) ), array( work( 40, 2400 ), work( 12, 0, false ) ) ), 'a payment whose block left the node\'s chain' );
		check( P::PAID !== $o->state, 'not paid' );
	}
);

test(
	'expiry: an unpaid invoice cancels the order; a payment after that goes to the merchant',
	static function (): void {
		$o = new Order( 'regtest' );
		same( 'cancel', $o->check( array( 'status' => 'expired' ) ), 'expired unpaid' );
		same( P::EXPIRED, $o->state, 'expired' );
		same( 'none', $o->check( array( 'status' => 'expired' ) ), 'once' );
		same( 'hold', $o->check( array( 'status' => 'pending', 'late' => true, 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ), 'a late payment seen' );
		same( P::LATE, $o->state, 'late' );
		same( 'none', $o->check( paid( 6, array( 'late' => true ) ) ), 'the late payment in blocks: never completion' );
		same( P::LATE, $o->state, 'still for the merchant' );
		same( 'note', $o->check( array( 'status' => 'expired' ) ), 'the late payment left the chain: a note' );
		same( P::LATE, $o->state, 'still for the merchant' );
		same( array( 'cancel:expired', 'hold:late', 'note:changed' ), $o->log, 'path' );
	}
);

// "Expired" is the wallet's clock: a wallet that does not follow the chain says it of a paid invoice too.
test(
	'the time to pay is over while the wallet does not follow the chain: the order waits, it is not cancelled',
	static function (): void {
		$cases = array(
			'at its node\'s tip, nobody paid' => array( 'cancel', array(), array() ),
			'its last sync failed'            => array( 'none', array( 'sync_error' => 'connection refused' ), array() ),
			'it is behind its node'           => array( 'none', array( 'synced_height' => 100 ), array() ),
			'it never reached its node'       => array( 'none', array( 'synced_height' => null, 'node_height' => null ), array() ),
			'it is scanning the chain'        => array( 'none', array( 'rescanning' => true ), array() ),
			'it is scanning after a restore'  => array( 'none', array( 'restore_scanning' => true ), array() ),
			'no wallet is open'               => array( 'none', array( 'loaded' => false ), array() ),
			'the payment came to light'       => array( 'none', array(), array( 'status' => 'paid', 'received' => 150000000, 'confirmations' => 1, 'txids' => array( W_TX1 ) ) ),
		);
		foreach ( $cases as $why => list( $want, $info, $later ) ) {
			$w    = new FakeWallet();
			$read = 0;
			$w->fallback = static function ( array $req ) use ( $info, $later, &$read ): array {
				$tip    = array( 'loaded' => true, 'network' => 'main', 'synced_height' => 160, 'node_height' => 160, 'sync_error' => null, 'rescanning' => false, 'restore_scanning' => false );
				$result = 'getinvoice' === $req['method']
					? inv( ( ++$read > 1 ? $later : array() ) + array( 'status' => 'expired', 'address' => M_ADDR, 'network' => 'main' ) )
					: array_merge( $tip, $info );
				return array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => $result ) ) );
			};
			$c = new \LatarisPay\Core\WalletClient( 'http://127.0.0.1:47334/', static fn() => '__cookie__:ab', $w, 'main' );
			try {
				$action = Evaluator::check( $c, 7, M_ADDR, 150000000, P::AWAITING, P::AWAITING, 'main', 'everyday', 1767229200 + 60 )['decision']['action'];
			} catch ( WalletException $e ) {
				$action = 'none'; // The wallet service cannot be read: the order waits.
			}
			same( $want, $action, $why );
		}
	}
);

// A rescan takes every payment out of its block until that block is read again: to an order it looks
// as if its payment had left the chain.
test(
	'while the wallet scans the chain again no order loses its standing; what the scan leaves is acted on after it',
	static function (): void {
		$pending = array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) );
		$short   = array( 'status' => 'underpaid', 'received' => 100000000, 'unconfirmed' => 100000000, 'txids' => array( W_TX1 ) );
		$cases   = array(
			'a paid order, its payment not read again yet' => array( P::PAID, P::PAID, $pending, 'hold' ),
			'a paid order, nothing read yet'               => array( P::PAID, P::PAID, array(), 'hold' ),
			'a payment in sight'                           => array( P::SEEN, P::SEEN, array(), 'note' ),
			'a payment in sight, one of two parts read'    => array( P::SEEN, P::SEEN, $short, 'hold' ),
			'a part paid, the time to pay over'            => array( P::UNDERPAID, P::UNDERPAID, array( 'status' => 'expired' ), 'hold' ),
			'a payment held as reversed'                   => array( P::REVERSED, P::SEEN, array(), 'note' ),
			'a late payment'                               => array( P::LATE, P::LATE, array( 'status' => 'expired' ), 'note' ),
		);
		foreach ( $cases as $what => list( $state, $target, $invoice, $after ) ) {
			foreach ( array( 'rescanning' => true, 'restore_scanning' => true, 'none' => false ) as $field => $scanning ) {
				$w           = new FakeWallet();
				$w->fallback = static function ( array $req ) use ( $invoice, $field, $scanning ): array {
					$tip    = array( 'loaded' => true, 'network' => 'regtest', 'synced_height' => 160, 'node_height' => 160, 'sync_error' => null, 'rescanning' => false, 'restore_scanning' => false );
					$result = 'getinvoice' === $req['method'] ? inv( $invoice + array( 'address' => W_ADDR ) ) : array_merge( $tip, array( $field => $scanning ) );
					return array( 'status' => 200, 'body' => json_encode( array( 'jsonrpc' => '2.0', 'id' => $req['id'], 'result' => $result ) ) );
				};
				$c = new \LatarisPay\Core\WalletClient( 'http://127.0.0.1:47534/', static fn() => '__cookie__:ab', $w, 'regtest' );
				try {
					$action = Evaluator::check( $c, 7, W_ADDR, 150000000, $state, $target, 'regtest', 'everyday', 1767225720, 1767225700, array( W_TX1 ), array( W_TX1 ) )['decision']['action'];
				} catch ( WalletException $e ) {
					same( WalletException::BEHIND, $e->kind, $what . ': why' );
					$action = 'kept';
				}
				same( $scanning ? 'kept' : $after, $action, $what . ( $scanning ? ', ' . $field : ', no scan' ) );
			}
		}
	}
);

test(
	'a scan that begins and ends between two questions of one check changes no order',
	static function (): void {
		$w       = new FakeWallet();
		$answers = array(
			inv( paid( 12 ) + array( 'address' => W_ADDR ) ),
			work( 0, null, true, 'pending' ), // The scan has taken the payment out of its block.
			array( 'loaded' => true, 'network' => 'regtest', 'synced_height' => 160, 'node_height' => 160, 'sync_error' => null, 'rescanning' => false, 'restore_scanning' => false ),
			inv( paid( 12 ) + array( 'address' => W_ADDR ) ),
			work( 12, 720 ), // And it has been read again.
		);
		array_map( array( $w, 'result' ), $answers );
		$c = new \LatarisPay\Core\WalletClient( 'http://127.0.0.1:47534/', static fn() => '__cookie__:ab', $w, 'regtest' );
		throws( WalletException::class, static fn() => Evaluator::check( $c, 7, W_ADDR, 150000000, P::PAID, P::PAID, 'regtest', 'everyday', 1767225720, 1767225700, array( W_TX1 ), array( W_TX1 ) ), 'asked again later' );
	}
);

test(
	'expiry with a payment in sight: the order is not cancelled until a second check misses it too',
	static function (): void {
		$pending = array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) );
		// On its way at the last check, missing for a moment after the time to pay, then in a block.
		$o = new Order( 'regtest' );
		$o->check( $pending );
		same( 'note', $o->check( array( 'status' => 'expired' ) ), 'missing once: a note, not cancelled' );
		same( P::AWAITING, $o->state, 'waiting again' );
		same( 'complete', $o->check( paid( 1 ), array( work( 1, 0 ) ) ), 'in a block: paid' );
		same( array( 'note:seen', 'note:dropped', 'complete:paid' ), $o->log, 'path' );

		// Really gone: cancelled at the next check, once.
		$o = new Order( 'regtest' );
		$o->check( $pending );
		$o->check( array( 'status' => 'expired' ) );
		same( 'cancel', $o->check( array( 'status' => 'expired' ) ), 'missing twice: cancelled' );
		same( 'none', $o->check( array( 'status' => 'expired' ) ), 'once' );
		same( array( 'note:seen', 'note:dropped', 'cancel:expired' ), $o->log, 'path' );

		// Still on its way after the time to pay: never cancelled.
		$o = new Order( 'regtest' );
		$o->check( $pending );
		same( 'none', $o->check( $pending, array(), 1767229200 + 1800 ), 'on its way' );
		same( P::SEEN, $o->state, 'seen' );
	}
);

test(
	'a late payment found before the expiry was noticed also goes to the merchant',
	static function (): void {
		$o = new Order( 'regtest' );
		same( 'hold', $o->check( paid( 3, array( 'late' => true ) ) ), 'late and paid' );
		same( P::LATE, $o->state, 'late' );
	}
);

test(
	'a payment that leaves the chain after it was seen: the order is not paid, and is held if it was',
	static function (): void {
		// Seen in the mempool, then dropped (replaced): back to waiting, nothing shipped.
		$o = new Order( 'regtest' );
		$o->check( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) );
		same( 'note', $o->check( array( 'status' => 'unpaid' ) ), 'dropped: a note' );
		same( P::AWAITING, $o->state, 'waiting again' );
		same( 'cancel', $o->check( array( 'status' => 'expired' ) ), 'and it can still expire' );

		// Paid, then a reorganisation takes the payment out of its block.
		$o = new Order( 'regtest' );
		same( 'complete', $o->check( paid( 1 ), array( work( 1, 0 ) ) ), 'paid' );
		same( 'hold', $o->check( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) ), 'back in the mempool: held' );
		same( P::REVERSED, $o->state, 'reversed' );
		same( 'note', $o->check( array( 'status' => 'unpaid' ) ), 'gone entirely: a note' );
		same( 'complete', $o->check( paid( 1 ), array( work( 1, 0 ) ) ), 'mined again: paid again' );
		same( array( 'complete:paid', 'hold:reversed', 'note:changed', 'complete:paid_again' ), $o->log, 'path' );

		// Paid on main with the rule met, then the payment is in a newer block with fewer confirmations:
		// still in the chain, so the order stays paid (only a payment that leaves the chain acts).
		$o = new Order();
		$o->check( paid( 12 ), array( work( 12, 720 ) ) );
		same( 'none', $o->check( paid( 2 ), array( work( 2, 120 ) ) ), 'fewer confirmations, still in a block: stays paid' );
		same( P::PAID, $o->state, 'paid' );

		// Underpaid in a block, then the payment vanished and the invoice expired: the merchant decides.
		$o = new Order( 'regtest' );
		$o->check( array( 'status' => 'underpaid', 'received' => 100000000, 'confirmations' => 1, 'txids' => array( W_TX1 ) ) );
		same( 'hold', $o->check( array( 'status' => 'expired' ) ), 'money gone, invoice expired: held, not cancelled' );
	}
);

test(
	'a wallet service that cannot be read changes nothing',
	static function (): void {
		$o = new Order( 'regtest' );
		$o->check( array( 'status' => 'pending', 'received' => 150000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1 ) ) );
		$before = array( $o->state, $o->target );
		$c      = new \LatarisPay\Core\WalletClient( 'http://127.0.0.1:47534/', static fn() => '__cookie__:ab', new FakeWallet(), 'regtest' );
		throws( WalletException::class, static fn() => Evaluator::check( $c, 7, W_ADDR, 150000000, $o->state, $o->target, 'regtest', 'everyday', 1767225720 ), 'unreachable throws' );
		// The invoice reads, but the work check cannot be made: throws too, so a paid order is never held for a node hiccup.
		$w = new FakeWallet();
		$w->result( inv( paid( 12 ) + array( 'address' => W_ADDR ) ) );
		$c = new \LatarisPay\Core\WalletClient( 'http://127.0.0.1:47534/', static fn() => '__cookie__:ab', $w, 'regtest' );
		throws( WalletException::class, static fn() => Evaluator::check( $c, 7, W_ADDR, 150000000, P::PAID, P::PAID, 'regtest', 'everyday', 1767225720, 1767225700, array( W_TX1 ), array( W_TX1 ) ), 'work unreadable throws' );
		same( $before, array( $o->state, $o->target ), 'the order kept its state' );
	}
);

test(
	'decide: a merchant-facing state never completes on its own',
	static function (): void {
		foreach ( array( P::LATE ) as $state ) {
			foreach ( array( P::AWAITING, P::SEEN, P::UNDERPAID, P::PAID, P::EXPIRED, P::LATE ) as $prev ) {
				foreach ( array( P::AWAITING, P::SEEN, P::UNDERPAID, P::PAID, P::EXPIRED, P::LATE ) as $target ) {
					$d = P::decide( $state, $prev, $target );
					check( 'complete' !== $d['action'] && 'cancel' !== $d['action'], "$state: $prev -> $target does not complete or cancel" );
				}
			}
		}
		foreach ( array( P::AWAITING, P::SEEN, P::UNDERPAID, P::PAID, P::EXPIRED, P::LATE, P::REVERSED ) as $state ) {
			foreach ( array( P::AWAITING, P::SEEN, P::UNDERPAID, P::EXPIRED, P::LATE ) as $target ) {
				check( 'complete' !== P::decide( $state, 'x', $target )['action'], "$state -> $target never completes" );
			}
		}
		check( Address::is_valid( M_ADDR, 'main' ), 'test address' );
	}
);

test(
	'money that completes the amount after the expiry is never credited automatically',
	static function (): void {
		$expires = 1767229200;
		$later   = $expires + 3 * 86400;
		// A dust-sized part before the expiry, the rest days later: the wallet says paid, not late.
		$o        = new Order( 'regtest' );
		$o->state = P::UNDERPAID;
		$o->target = P::UNDERPAID;
		$both     = array( 'txids' => array( W_TX1, W_TX2 ), 'confirmations' => 1 );
		$act      = $o->check( paid( 1, $both ), array( work( 3, 6, true, 'confirmed', array( 'value' => 5000, 'time' => $expires - 600 ) ), work( 1, 2, true, 'confirmed', array( 'value' => 149995000, 'time' => $later - 600 ) ) ), $later );
		same( 'hold', $act, 'held for the merchant' );
		same( P::LATE, $o->state, 'late' );
		same( array( 'hold:late' ), $o->log, 'with the late note' );
		// Both parts before the expiry, checked after it: paid.
		$o        = new Order( 'regtest' );
		$o->state = P::UNDERPAID;
		$o->target = P::UNDERPAID;
		$o->check( paid( 1, $both ), array( work( 3, 6, true, 'confirmed', array( 'value' => 100000000, 'time' => $expires - 900 ) ), work( 1, 2, true, 'confirmed', array( 'value' => 50000000, 'time' => $expires - 1 ) ) ), $expires + 600 );
		same( P::PAID, $o->state, 'in time: paid' );
		// A payment first seen one second at or after the expiry is late, as the wallet counts it.
		$o = new Order( 'regtest' );
		$o->check( paid( 1 ), array( work( 1, 2, true, 'confirmed', array( 'time' => $expires ) ) ), $expires + 60 );
		same( P::LATE, $o->state, 'first seen at the expiry: late' );
		// Sent in time but left unconfirmed past the grace: an option on the rate, refused.
		$o = new Order( 'regtest' );
		$o->check( paid( 1 ), array( work( 1, 2, true, 'confirmed', array( 'time' => $expires - 60 ) ) ), $expires + P::CONFIRM_GRACE + 1 );
		same( P::LATE, $o->state, 'found in a block after the grace: held' );
		same( array( 'hold:confirmed_late' ), $o->log, 'with its own note' );
		// Found in a block within the grace, deep enough later: paid.
		$o = new Order( 'regtest', 'large' );
		$o->check( paid( 1 ), array( work( 1, 2, true, 'confirmed', array( 'time' => $expires - 60 ) ) ), $expires + 600 );
		same( P::SEEN, $o->state, 'in a block within the grace, not deep enough yet' );
		$o->check( paid( 6 ), array( work( 6, 12, true, 'confirmed', array( 'time' => $expires - 60 ) ) ), $expires + P::CONFIRM_GRACE + 7200 );
		same( P::PAID, $o->state, 'deep enough later: paid (first found in a block within the grace)' );
	}
);

test(
	'after an order is paid, later money to its address is a note only; only a paying transaction leaving the chain acts',
	static function (): void {
		$o = new Order( 'regtest', 'large' );
		same( 'complete', $o->check( paid( 6 ), array( work( 6, 3600 ) ) ), 'paid' );
		same( array( W_TX1 ), $o->paid, 'the paying transaction is kept' );
		// Anyone can send a small payment to the address afterwards: not in a block yet, or with
		// little work on top. Only the paying transaction is read; the order stays paid.
		$both = array( 'status' => 'overpaid', 'received' => 150005000, 'txids' => array( W_TX1, W_TX2 ) );
		same( 'note', $o->check( paid( 6, $both ), array( work( 6, 3600 ) ) ), 'a note for the merchant' );
		same( array( 'complete:paid', 'note:more_money' ), $o->log, 'never on hold, never paid again' );
		same( P::PAID, $o->state, 'still paid' );
		same( 'none', $o->check( paid( 7, $both ), array( work( 7, 4200 ) ) ), 'the same payments again: nothing' );
		// Many small payments: still only the paying transaction is read, never "too many".
		$many = array();
		for ( $i = 0; $i < 30; $i++ ) {
			$many[] = sprintf( '%064x', $i + 1000 );
		}
		same( 'note', $o->check( paid( 8, array( 'status' => 'overpaid', 'received' => 150030000, 'txids' => array_merge( array( W_TX1 ), $many ) ) ), array( work( 8, 4800 ) ) ), '30 more payments: a note' );
		same( P::PAID, $o->state, 'still paid' );
		// A late, confirmed payment cannot hide the paying one leaving the chain.
		$late = array( 'status' => 'paid', 'received' => 300000000, 'unconfirmed' => 150000000, 'txids' => array( W_TX1, W_TX2 ) );
		same( 'hold', $o->check( paid( 1, $late ), array( work( 0, null, true, 'pending' ) ) ), 'the paying transaction back in the mempool: held' );
		same( P::REVERSED, $o->state, 'reversed' );
		// Mined again and deep enough: paid again.
		same( 'complete', $o->check( paid( 6, $both ), array( work( 6, 3600 ) ) ), 'back with the work: paid again' );
		same( 'paid_again', explode( ':', end( $o->log ) )[1], 'as paid again' );
	}
);
