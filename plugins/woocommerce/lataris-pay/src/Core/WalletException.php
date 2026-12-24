<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/**
 * A call to the wallet service that did not give a usable answer. `kind` says why; the message is
 * for the shop's log and never holds a credential.
 */
class WalletException extends \RuntimeException {

	/** The connection failed or timed out. */
	public const UNREACHABLE = 'unreachable';

	/** The wallet service refused the credential (401). */
	public const AUTH = 'auth';

	/** No credential could be read (the cookie file is missing, unreadable or malformed). */
	public const CREDENTIAL = 'credential';

	/** Another HTTP status than 200. */
	public const HTTP = 'http';

	/** The wallet service answered with a JSON-RPC error (`rpc_code`). */
	public const RPC = 'rpc';

	/** The answer is not what the API documents, or does not match what was asked. */
	public const RESPONSE = 'response';

	/** The wallet answers but does not follow the chain at the moment (no node, behind it, or scanning). */
	public const BEHIND = 'behind';

	/** The plugin is not set up (no wallet URL or no credential). */
	public const NOT_CONFIGURED = 'not_configured';

	/**
	 * One of the constants above.
	 *
	 * @var string
	 */
	public $kind;

	/**
	 * The JSON-RPC error code, for kind RPC.
	 *
	 * @var int
	 */
	public $rpc_code;

	/**
	 * Set up.
	 *
	 * @param string $kind     Kind.
	 * @param string $message  For the log.
	 * @param int    $rpc_code JSON-RPC error code.
	 */
	public function __construct( string $kind, string $message, int $rpc_code = 0 ) {
		parent::__construct( $message );
		$this->kind     = $kind;
		$this->rpc_code = $rpc_code;
	}
}
