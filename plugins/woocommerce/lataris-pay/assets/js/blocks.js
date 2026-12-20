/**
 * Lataris Pay in the block checkout: registers the payment method with WooCommerce's block
 * registry. The order is placed through the gateway's own server-side handler, as in the classic
 * checkout. Plain JavaScript using the globals WooCommerce and WordPress provide.
 */
( function () {
	'use strict';

	var registry = window.wc && window.wc.wcBlocksRegistry;
	var settings = window.wc && window.wc.wcSettings;
	var element = window.wp && window.wp.element;
	var entities = window.wp && window.wp.htmlEntities;
	if ( ! registry || ! settings || ! element ) {
		return;
	}
	var data = settings.getSetting( 'lataris_pay_data', {} );
	var decode = entities && entities.decodeEntities ? entities.decodeEntities : function ( s ) {
		return s;
	};
	var title = decode( data.title || '' );
	var description = decode( data.description || '' );

	function Content() {
		return element.createElement( 'p', null, description );
	}

	function Label() {
		return element.createElement( 'span', null, title );
	}

	registry.registerPaymentMethod( {
		name: 'lataris_pay',
		label: element.createElement( Label, null ),
		content: element.createElement( Content, null ),
		edit: element.createElement( Content, null ),
		canMakePayment: function () {
			return true;
		},
		ariaLabel: decode( data.ariaLabel || title ),
		supports: { features: data.supports || [ 'products' ] },
	} );
} )();
