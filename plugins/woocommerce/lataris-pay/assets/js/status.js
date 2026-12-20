/**
 * Lataris Pay: keeps the payment box's message current. Asks this shop (never anyone else) for the
 * order's state every 10 seconds and reloads the page when the stage changes. Plain JavaScript.
 */
( function () {
	'use strict';

	var box = document.querySelector( '.ltrpay-box[data-ltrpay-live="1"]' );
	if ( ! box || ! window.fetch ) {
		return;
	}
	var url = box.getAttribute( 'data-ltrpay-status' );
	var stage = box.getAttribute( 'data-ltrpay-stage' );
	var message = box.querySelector( '.ltrpay-message' );
	var failures = 0;

	function poll() {
		window
			.fetch( url, { credentials: 'omit', cache: 'no-store', headers: { Accept: 'application/json' } } )
			.then( function ( r ) {
				if ( ! r.ok ) {
					throw new Error( String( r.status ) );
				}
				return r.json();
			} )
			.then( function ( data ) {
				failures = 0;
				if ( data && typeof data.stage === 'string' && data.stage !== stage ) {
					window.location.reload();
					return;
				}
				if ( data && typeof data.message === 'string' && message ) {
					message.textContent = data.message;
				}
				schedule();
			} )
			.catch( function () {
				failures += 1;
				schedule();
			} );
	}

	function schedule() {
		// Slow down after failures, up to two minutes.
		window.setTimeout( poll, Math.min( 120000, 10000 * Math.pow( 2, Math.min( failures, 4 ) ) ) );
	}

	schedule();
} )();
