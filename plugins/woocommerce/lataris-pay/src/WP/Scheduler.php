<?php
/**
 * The scheduled check (Action Scheduler, shipped with WooCommerce): once a minute, the orders due
 * for a look are checked against the wallet service, so a webhook that never arrives only delays
 * an order.
 *
 * @package LatarisPay
 */

namespace LatarisPay\WP;

defined( 'ABSPATH' ) || exit;

/** Scheduled checks. */
final class Scheduler {

	/** The recurring action. */
	public const HOOK = 'lataris_pay_sweep';

	/** Action Scheduler group. */
	public const GROUP = 'lataris-pay';

	/** Orders checked per run. */
	private const BATCH = 20;

	/** Hook in. */
	public static function register(): void {
		add_action( self::HOOK, array( self::class, 'sweep' ) );
		add_action( 'action_scheduler_init', array( self::class, 'ensure' ) );
	}

	/** Schedule the recurring check if it is not scheduled. */
	public static function ensure(): void {
		if ( ! function_exists( 'as_has_scheduled_action' ) || ! function_exists( 'as_schedule_recurring_action' ) ) {
			return;
		}
		if ( ! as_has_scheduled_action( self::HOOK, array(), self::GROUP ) ) {
			as_schedule_recurring_action( time() + 60, MINUTE_IN_SECONDS, self::HOOK, array(), self::GROUP, true );
		}
	}

	/** Remove the recurring check (deactivation, uninstall). */
	public static function unschedule(): void {
		if ( function_exists( 'as_unschedule_all_actions' ) ) {
			as_unschedule_all_actions( self::HOOK, array(), self::GROUP );
		}
	}

	/** Check the orders that are due. */
	public static function sweep(): void {
		if ( ! Settings::ready() ) {
			return;
		}
		foreach ( Orders::due( self::BATCH ) as $order_id ) {
			Orders::check( $order_id, 'schedule' );
		}
	}
}
