<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** An amount that is malformed, out of range or cannot be converted exactly. */
class AmountException extends \RuntimeException {
}
