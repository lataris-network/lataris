<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\Core;

defined( 'LATARIS_PAY_CORE' ) || exit;

/** An address that is not a valid Lataris address for the expected network. */
class AddressException extends \RuntimeException {
}
