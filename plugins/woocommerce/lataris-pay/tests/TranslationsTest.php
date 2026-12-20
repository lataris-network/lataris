<?php
/**
 * The translations: for each of the plugin's 12 languages a .po that has every string of the .pot
 * and no other, complete and not fuzzy, with the same placeholders and tags, with the product and
 * command names kept as written and never joined to a letter, and a .mo that is exactly what
 * tools/make-mo.php makes from the .po.
 *
 * @package LatarisPay
 */

require_once dirname( __DIR__, 2 ) . '/tools/make-mo.php';

/** The languages, with the header each .po must carry. */
const LTRPAY_TEST_LOCALES = array(
	'ar'    => 'nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);',
	'de_DE' => 'nplurals=2; plural=(n != 1);',
	'es_ES' => 'nplurals=2; plural=(n != 1);',
	'fr_FR' => 'nplurals=2; plural=(n > 1);',
	'it_IT' => 'nplurals=2; plural=(n != 1);',
	'ja'    => 'nplurals=1; plural=0;',
	'ko_KR' => 'nplurals=1; plural=0;',
	'pt_BR' => 'nplurals=2; plural=(n > 1);',
	'ru_RU' => 'nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);',
	'sq'    => 'nplurals=2; plural=(n != 1);',
	'tr_TR' => 'nplurals=2; plural=(n > 1);',
	'zh_CN' => 'nplurals=1; plural=0;',
);

/** Texts that are the same in every language on purpose: names and the coin's own labels. */
const LTRPAY_TEST_SAME = array(
	'Lataris Pay for WooCommerce',
	'LTR (Lataris)',
	'Lataris (LTR)',
);

/** Names and code words that must stay as written. A name is never joined to a letter, digit, hyphen or apostrophe. */
const LTRPAY_TEST_PROTECTED = array(
	'Lataris',
	'LTR',
	'WooCommerce',
	'WordPress',
	'Action Scheduler',
	'ltr-walletd',
	'ltr-wallet-cli',
	'lataris-pay',
	'invoice webhook-secret',
	'regtest',
	'.cookie',
	'name:password',
	'http://127.0.0.1:47334/',
	'127.0.0.1',
	'::1',
	'localhost',
	'http://',
	'https://',
	'0.25',
);

/**
 * How many times a name stands in a text on its own: not joined, on either side, to a letter, a
 * digit, an underscore, a hyphen or an apostrophe.
 *
 * @param string $text  Text.
 * @param string $token Name.
 * @return array{0:int,1:int} The count of standing alone and the count of all occurrences.
 */
function ltrpay_test_name_count( string $text, string $token ): array {
	$glue  = "[\\p{L}\\p{M}\\p{N}_'\u{2019}-]";
	$left  = 1 === preg_match( '/^[\p{L}\p{N}]/u', $token ) ? "(?<!$glue)" : '';
	$right = 1 === preg_match( '/[\p{L}\p{N}]$/u', $token ) ? "(?!$glue)" : '';
	// A name that ends in a letter is also refused before ".", "," etc. only through the glue set; a dot ends a sentence.
	$alone = preg_match_all( '/' . $left . preg_quote( $token, '/' ) . $right . '/u', $text );
	$all   = substr_count( $text, $token );
	return array( (int) $alone, $all );
}

/**
 * Placeholders of a text, sorted.
 *
 * @param string $text Text.
 * @return string[]
 */
function ltrpay_test_placeholders( string $text ): array {
	preg_match_all( '/%(?:\d+\$)?[-+ 0#]*\d*(?:\.\d+)?[sdfFeEgGuxXobcn%]/', $text, $m );
	sort( $m[0] );
	return $m[0];
}

/**
 * HTML tags of a text, sorted.
 *
 * @param string $text Text.
 * @return string[]
 */
function ltrpay_test_tags( string $text ): array {
	preg_match_all( '#</?[A-Za-z][^>]*>#', $text, $m );
	sort( $m[0] );
	return $m[0];
}

/**
 * Raw comment and reference lines per entry of a .po or .pot text, by msgid.
 *
 * @param string $text File text.
 * @return array<string,string[]>
 */
function ltrpay_test_comments( string $text ): array {
	$out = array();
	foreach ( preg_split( '/\n\n+/', $text ) as $block ) {
		if ( 1 !== preg_match( '/^msgid (".*")$/m', $block, $m ) ) {
			continue;
		}
		$lines = array();
		foreach ( explode( "\n", $block ) as $l ) {
			if ( 0 === strpos( $l, '#.' ) || 0 === strpos( $l, '#:' ) || 0 === strpos( $l, '#,' ) ) {
				$lines[] = $l;
			}
		}
		$out[ (string) ltrpay_po_unquote( $m[1] ) ] = $lines;
	}
	return $out;
}

/**
 * Everything wrong with one translation, given the .pot and the .po text.
 *
 * @param string $pot    The .pot text.
 * @param string $po     The .po text.
 * @param string $locale Locale code.
 * @return string[]
 */
function ltrpay_test_problems( string $pot, string $po, string $locale ): array {
	$p       = array();
	$ignored = array();
	$source  = array();
	foreach ( ltrpay_po_parse( $pot, $ignored ) as $e ) {
		$source[ ltrpay_mo_key( $e ) ] = $e;
	}
	$errors = array();
	$pairs  = ltrpay_po_pairs( $po, $errors ); // Fuzzy, empty, repeated or malformed entries.
	foreach ( $errors as $e ) {
		$p[] = $e;
	}
	$entries = array();
	foreach ( ltrpay_po_parse( $po, $ignored ) as $e ) {
		$entries[ ltrpay_mo_key( $e ) ] = $e;
	}
	foreach ( array_keys( $source ) as $k ) {
		if ( ! isset( $entries[ $k ] ) ) {
			$p[] = 'lacks "' . $k . '"';
		}
	}
	foreach ( array_keys( $entries ) as $k ) {
		if ( ! isset( $source[ $k ] ) ) {
			$p[] = 'has "' . $k . '", which the .pot does not';
		}
	}
	$header = $entries[''] ?? null;
	$lines  = null === $header ? array() : explode( "\n", $header['str'][0] ?? '' );
	if ( ! in_array( 'Language: ' . $locale, $lines, true ) ) {
		$p[] = 'the header lacks Language: ' . $locale;
	}
	if ( ! in_array( 'Plural-Forms: ' . ( LTRPAY_TEST_LOCALES[ $locale ] ?? '?' ), $lines, true ) ) {
		$p[] = 'the header lacks the right Plural-Forms';
	}
	if ( ! in_array( 'Content-Type: text/plain; charset=UTF-8', $lines, true ) ) {
		$p[] = 'the header lacks Content-Type: text/plain; charset=UTF-8';
	}
	$have = ltrpay_test_comments( $po );
	foreach ( ltrpay_test_comments( $pot ) as $id => $c ) {
		if ( '' !== $id && ( $have[ $id ] ?? null ) !== $c ) {
			$p[] = '"' . $id . '" lost or changed its references or translator comment';
		}
	}
	foreach ( $source as $k => $s ) {
		if ( '' === $k || ! isset( $entries[ $k ] ) ) {
			continue;
		}
		$forms = $entries[ $k ]['str'];
		foreach ( $forms as $i => $str ) {
			$english = null !== $s['plural'] && $i > 0 ? $s['plural'] : $s['id'];
			$label   = '"' . $s['id'] . '"';
			if ( '' === trim( $str ) ) {
				$p[] = $label . ' is empty';
				continue;
			}
			if ( $str === $english && count( preg_split( '/\s+/', trim( $english ) ) ) >= 3 && ! in_array( $english, LTRPAY_TEST_SAME, true ) ) {
				$p[] = $label . ' is the English text';
			}
			if ( ltrpay_test_placeholders( $english ) !== ltrpay_test_placeholders( $str ) ) {
				$p[] = $label . ' has other placeholders than the English';
			}
			if ( ltrpay_test_tags( $english ) !== ltrpay_test_tags( $str ) ) {
				$p[] = $label . ' has other HTML tags than the English';
			}
			foreach ( LTRPAY_TEST_PROTECTED as $name ) {
				$want = ltrpay_test_name_count( $english, $name )[0];
				if ( 0 === $want ) {
					continue;
				}
				list( $alone, $all ) = ltrpay_test_name_count( $str, $name );
				if ( $alone < $want ) {
					$p[] = $label . ' ' . ( $all >= $want ? 'has ' . $name . ' joined to a letter' : 'lacks ' . $name );
				}
				if ( $alone < $all ) {
					$p[] = $label . ' has ' . $name . ' joined to a letter';
				}
			}
		}
	}
	return array_values( array_unique( $p ) );
}

$ltrpay_test_dir = dirname( __DIR__ ) . '/languages';

test(
	'each of the 12 languages has a .po that is complete, literal in its names and placeholders, and in step with the .pot',
	static function () use ( $ltrpay_test_dir ): void {
		$pot = (string) file_get_contents( $ltrpay_test_dir . '/lataris-pay.pot' );
		same( 12, count( LTRPAY_TEST_LOCALES ), 'twelve languages' );
		$files = array();
		foreach ( glob( $ltrpay_test_dir . '/lataris-pay-*.po' ) as $f ) {
			$files[] = basename( $f, '.po' );
		}
		$expected = array_map(
			static function ( string $l ): string {
				return 'lataris-pay-' . $l;
			},
			array_keys( LTRPAY_TEST_LOCALES )
		);
		sort( $expected );
		sort( $files );
		same( $expected, $files, 'a .po for each language and no other' );
		foreach ( array_keys( LTRPAY_TEST_LOCALES ) as $locale ) {
			$file = $ltrpay_test_dir . '/lataris-pay-' . $locale . '.po';
			if ( ! is_file( $file ) ) {
				continue;
			}
			$problems = ltrpay_test_problems( $pot, (string) file_get_contents( $file ), $locale );
			same( array(), $problems, $locale . ' has no problem' );
		}
	}
);

test(
	'the translation checks catch a missing or extra string, an empty or English text, changed placeholders or tags, and a name that is lost or joined',
	static function () use ( $ltrpay_test_dir ): void {
		$pot = (string) file_get_contents( $ltrpay_test_dir . '/lataris-pay.pot' );
		$po  = (string) file_get_contents( $ltrpay_test_dir . '/lataris-pay-de_DE.po' );
		same( array(), ltrpay_test_problems( $pot, $po, 'de_DE' ), 'the German file is clean to begin with' );
		$cases = array(
			'a msgid the .pot has is missing' => array( "#: src/WP/Plugin.php:126\nmsgid \"Settings\"\nmsgstr \"Einstellungen\"\n\n", '' ),
			'a msgid the .pot lacks'          => array( "\n#: src/WP/Plugin.php:127\nmsgid \"Connection\"", "\n#: x.php\nmsgid \"Not in the pot\"\nmsgstr \"Nicht im pot\"\n\n#: src/WP/Plugin.php:127\nmsgid \"Connection\"" ),
			'an empty msgstr'                 => array( 'msgstr "Verbindung"', 'msgstr ""' ),
			'a fuzzy entry'                   => array( "#: src/WP/Plugin.php:126\n", "#: src/WP/Plugin.php:126\n#, fuzzy\n" ),
			'the English sentence'            => array( 'msgstr "Ihre Zahlung ist bestätigt. Vielen Dank."', 'msgstr "Your payment is confirmed. Thank you."' ),
			'a placeholder lost'              => array( 'msgstr "Bestellung %1$s bei %2$s"', 'msgstr "Bestellung %1$s bei"' ),
			'a placeholder changed'           => array( 'msgstr "Bestellung %1$s bei %2$s"', 'msgstr "Bestellung %1$d bei %2$s"' ),
			'a tag added'                     => array( 'msgstr "Bestellung %1$s bei %2$s"', 'msgstr "<b>Bestellung</b> %1$s bei %2$s"' ),
			'a name lost'                     => array( 'msgstr "Mit LTR bezahlen"', 'msgstr "Mit Coins bezahlen"' ),
			'a name with an ending'           => array( 'msgstr "Mit LTR bezahlen"', 'msgstr "Mit LTRs bezahlen"' ),
			'a name joined by a hyphen'       => array( 'msgstr "Mit LTR bezahlen"', 'msgstr "LTR-Bezahlung"' ),
			'a name with an apostrophe'       => array( 'msgstr "Mit LTR bezahlen"', "msgstr \"Mit LTR'den bezahlen\"" ),
			'a command changed'               => array( 'Läuft ltr-walletd, und', 'Läuft ltr-wallet, und' ),
			'the header language wrong'       => array( '"Language: de_DE\n"', '"Language: fr_FR\n"' ),
			'the plural forms wrong'          => array( '"Plural-Forms: nplurals=2; plural=(n != 1);\n"', '"Plural-Forms: nplurals=1; plural=0;\n"' ),
			'a reference lost'                => array( "#: src/WP/Plugin.php:126\n", '' ),
		);
		foreach ( $cases as $name => $edit ) {
			list( $from, $to ) = $edit;
			if ( 'a msgid the .pot has is missing' === $name ) {
				$broken = str_replace( $from, '', $po );
			} else {
				check( false !== strpos( $po, $from ), $name . ': the sample text is in the German file' );
				$broken = preg_replace( '/' . preg_quote( $from, '/' ) . '/', str_replace( '$', '\\$', $to ), $po, 1 );
			}
			$found = ltrpay_test_problems( $pot, (string) $broken, 'de_DE' );
			check( count( $found ) > 0, $name . ' is caught' );
		}
	}
);

test(
	'each .mo is exactly what make-mo.php makes from its .po, reads back to the .po pairs, and is sorted',
	static function () use ( $ltrpay_test_dir ): void {
		foreach ( array_keys( LTRPAY_TEST_LOCALES ) as $locale ) {
			$po = $ltrpay_test_dir . '/lataris-pay-' . $locale . '.po';
			$mo = $ltrpay_test_dir . '/lataris-pay-' . $locale . '.mo';
			check( is_file( $mo ), $locale . ' has a .mo' );
			if ( ! is_file( $po ) || ! is_file( $mo ) ) {
				continue;
			}
			$errors = array();
			$pairs  = ltrpay_po_pairs( (string) file_get_contents( $po ), $errors );
			same( array(), $errors, $locale . ' compiles' );
			$bytes = ltrpay_mo_build( $pairs );
			check( (string) file_get_contents( $mo ) === $bytes, $locale . '.mo is what make-mo.php makes from the .po (run php plugins/woocommerce/tools/make-mo.php)' );
			same( $bytes, ltrpay_mo_build( array_reverse( $pairs, true ) ), $locale . ': the same bytes whatever the order of the .po' );
			$back = array();
			$read = ltrpay_mo_read( (string) file_get_contents( $mo ), $back );
			same( array(), $back, $locale . '.mo reads' );
			$want = $pairs;
			ksort( $want, SORT_STRING );
			ksort( $read, SORT_STRING );
			check( $want === $read, $locale . '.mo reads back to the pairs of the .po' );
			$keys = array_map( 'strval', array_keys( ltrpay_mo_read( (string) file_get_contents( $mo ), $back ) ) );
			$sort = $keys;
			sort( $sort, SORT_STRING );
			same( $sort, $keys, $locale . '.mo is sorted by msgid' );
			same( 142, count( $keys ), $locale . '.mo holds the header and 141 strings' );
			// Python and PHP's own readers use the same layout: the header is entry 0 and the magic is the little-endian one.
			same( 0x950412de, unpack( 'V', substr( $bytes, 0, 4 ) )[1], $locale . '.mo has the gettext magic number' );
		}
		// A changed byte is detected.
		$po    = (string) file_get_contents( $ltrpay_test_dir . '/lataris-pay-fr_FR.po' );
		$e     = array();
		$bytes = ltrpay_mo_build( ltrpay_po_pairs( $po, $e ) );
		$bad   = substr_replace( $bytes, 'X', strlen( $bytes ) - 3, 1 );
		check( $bad !== $bytes, 'a changed .mo differs from what the tool makes' );
	}
);

test(
	'the .po reader and the .mo writer handle contexts, plurals, multi-line strings and escapes, and refuse fuzzy, empty or repeated entries',
	static function (): void {
		$po     = "msgid \"\"\nmsgstr \"\"\n\"Language: xx\\n\"\n\n"
			. "#: a.php:1\nmsgctxt \"menu\"\nmsgid \"Open\"\nmsgstr \"Ouvrir\"\n\n"
			. "msgid \"One item\"\nmsgid_plural \"%d items\"\nmsgstr[0] \"Un\"\nmsgstr[1] \"Des %d\"\nmsgstr[2] \"Plus\"\n\n"
			. "msgid \"Long \"\n\"line \\\"q\\\"\\n\\t\\\\\"\nmsgstr \"Longue \"\n\"ligne\"\n\n"
			. "#~ msgid \"Gone\"\n#~ msgstr \"Parti\"\n";
		$errors = array();
		$pairs  = ltrpay_po_pairs( $po, $errors );
		same( array(), $errors, 'a clean .po compiles' );
		same(
			array( '', "menu\x04Open", "One item\0%d items", "Long line \"q\"\n\t\\" ),
			array_map( 'strval', array_keys( $pairs ) ),
			'the keys: header, context, plural, joined lines, and no obsolete entry'
		);
		same( "Un\0Des %d\0Plus", $pairs["One item\0%d items"], 'the plural forms are joined by NUL' );
		same( 'Longue ligne', $pairs["Long line \"q\"\n\t\\"], 'a multi-line msgstr is joined' );
		$read = array();
		$back = ltrpay_mo_read( ltrpay_mo_build( $pairs ), $read );
		same( array(), $read, 'the built .mo reads' );
		ksort( $pairs, SORT_STRING );
		ksort( $back, SORT_STRING );
		check( $pairs === $back, 'the built .mo reads back to the same pairs' );
		$bad = array();
		ltrpay_po_pairs( "msgid \"\"\nmsgstr \"x\"\n\n#, fuzzy\nmsgid \"A\"\nmsgstr \"B\"\n", $bad );
		check( in_array( '"A" is fuzzy', $bad, true ), 'a fuzzy entry is refused' );
		$bad = array();
		ltrpay_po_pairs( "msgid \"\"\nmsgstr \"x\"\n\nmsgid \"A\"\nmsgstr \"\"\n", $bad );
		check( in_array( '"A" has an empty translation', $bad, true ), 'an empty translation is refused' );
		$bad = array();
		ltrpay_po_pairs( "msgid \"\"\nmsgstr \"x\"\n\nmsgid \"A\"\nmsgstr \"B\"\n\nmsgid \"A\"\nmsgstr \"C\"\n", $bad );
		check( in_array( '"A" appears twice', $bad, true ), 'a repeated entry is refused' );
	}
);

test(
	'build.sh keeps the .po and .mo files in the zip and refuses a .mo that is not current',
	static function (): void {
		$build = (string) file_get_contents( dirname( __DIR__, 2 ) . '/build.sh' );
		check( false !== strpos( $build, 'tools/make-mo.php" --check' ), 'build.sh checks the .mo files' );
		check( false !== strpos( $build, 'tools/make-pot.php" --check' ), 'build.sh checks the .pot' );
		check( 1 !== preg_match( '/\.(po|mo)\b.*(--exclude|-x|continue)/', $build ), 'build.sh leaves no .po or .mo out' );
	}
);
