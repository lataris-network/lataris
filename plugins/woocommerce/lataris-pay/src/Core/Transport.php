<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** One HTTP POST to the wallet service. The WordPress implementation uses the HTTP API. */
interface Transport {

	/**
	 * POST `$body` to `$url` with `$headers`, following no redirect.
	 *
	 * @param string               $url     The wallet service's URL.
	 * @param array<string,string> $headers Request headers.
	 * @param string               $body    JSON body.
	 * @param int                  $timeout Seconds.
	 * @return array{status:int,body:string}
	 * @throws WalletException With kind UNREACHABLE when no answer came.
	 */
	public function post( string $url, array $headers, string $body, int $timeout ): array;
}
