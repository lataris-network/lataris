<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** A lataris: payment link that the wallets would refuse. */
class PaymentUriException extends \RuntimeException {
}
