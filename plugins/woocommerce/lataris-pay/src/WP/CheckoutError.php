<?php
/**
 * @package LatarisPay
 */

namespace LatarisPay\WP;

defined( 'ABSPATH' ) || exit;

/** A checkout that cannot go on; the message is a translated sentence for the customer. */
final class CheckoutError extends \RuntimeException {
}
