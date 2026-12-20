<?php
/**
 * Writes plugins/woocommerce/lataris-pay/languages/lataris-pay.pot from the plugin's PHP sources,
 * with PHP alone (no WP-CLI or gettext needed). Usage, from the repository root:
 *
 *     php plugins/woocommerce/tools/make-pot.php          # write the file
 *     php plugins/woocommerce/tools/make-pot.php --check  # exit 1 if the file is not current
 *
 * It reads every gettext call (__, _e, _x, _n, esc_html__, esc_html_e, esc_attr__, esc_attr_e,
 * esc_html_x, esc_attr_x), refuses any whose text is not a plain string or whose domain is not
 * lataris-pay, keeps "translators:" comments, and adds the plugin header's name and description.
 * The output is the same for the same sources: entries in file and line order, no creation date.
 *
 * @package LatarisPay
 */

if ( PHP_SAPI !== 'cli' ) {
	exit( 1 );
}

/** The plugin folder. */
const LTRPAY_PLUGIN = __DIR__ . '/../lataris-pay';

/**
 * Value of a PHP string literal token; null for anything else.
 *
 * @param string $t Token text.
 */
function ltrpay_literal( string $t ): ?string {
	if ( strlen( $t ) >= 2 && "'" === $t[0] && "'" === substr( $t, -1 ) ) {
		return strtr( substr( $t, 1, -1 ), array( "\\'" => "'", '\\\\' => '\\' ) );
	}
	if ( strlen( $t ) >= 2 && '"' === $t[0] && '"' === substr( $t, -1 ) ) {
		$inner = substr( $t, 1, -1 );
		if ( preg_match( '/(?<!\\\\)\$/', $inner ) ) {
			return null; // Interpolation.
		}
		return stripcslashes( $inner );
	}
	return null;
}

/**
 * Every gettext call in the plugin's PHP files (tests excluded).
 *
 * @param string[] $errors Problems found.
 * @return array<int,array{msgid:string,plural:?string,context:?string,ref:string,comment:string}>
 */
function ltrpay_scan( array &$errors ): array {
	$functions = array(
		'__'          => array( 'text', 'domain' ),
		'_e'          => array( 'text', 'domain' ),
		'esc_html__'  => array( 'text', 'domain' ),
		'esc_html_e'  => array( 'text', 'domain' ),
		'esc_attr__'  => array( 'text', 'domain' ),
		'esc_attr_e'  => array( 'text', 'domain' ),
		'_x'          => array( 'text', 'context', 'domain' ),
		'esc_html_x'  => array( 'text', 'context', 'domain' ),
		'esc_attr_x'  => array( 'text', 'context', 'domain' ),
		'_n'          => array( 'text', 'plural', null, 'domain' ),
	);
	$files     = array( realpath( LTRPAY_PLUGIN . '/lataris-pay.php' ), realpath( LTRPAY_PLUGIN . '/uninstall.php' ) );
	$it        = new RecursiveIteratorIterator( new RecursiveDirectoryIterator( realpath( LTRPAY_PLUGIN . '/src' ), FilesystemIterator::SKIP_DOTS ) );
	foreach ( $it as $f ) {
		if ( 'php' === $f->getExtension() ) {
			$files[] = $f->getPathname();
		}
	}
	$base = realpath( LTRPAY_PLUGIN );
	$rel  = static fn( string $p ): string => ltrim( str_replace( '\\', '/', substr( $p, strlen( $base ) ) ), '/' );
	usort( $files, static fn( $a, $b ) => strcmp( $rel( $a ), $rel( $b ) ) );

	$out = array();
	foreach ( $files as $file ) {
		$tokens  = token_get_all( (string) file_get_contents( $file ) );
		$n       = count( $tokens );
		$comment = '';
		$cline   = 0;
		for ( $i = 0; $i < $n; $i++ ) {
			$tok = $tokens[ $i ];
			if ( is_array( $tok ) && T_COMMENT === $tok[0] && false !== stripos( $tok[1], 'translators:' ) ) {
				$text    = trim( preg_replace( '#^(/\*+|//)|\*+/$#', '', $tok[1] ) );
				$comment = trim( preg_replace( '/\s*\n\s*\*?\s*/', ' ', $text ) );
				$cline   = $tok[2];
				continue;
			}
			if ( ! is_array( $tok ) || T_STRING !== $tok[0] || ! isset( $functions[ $tok[1] ] ) ) {
				continue;
			}
			// A method or a definition with the same name is not a call.
			$prev = $i - 1;
			while ( $prev >= 0 && is_array( $tokens[ $prev ] ) && T_WHITESPACE === $tokens[ $prev ][0] ) {
				--$prev;
			}
			if ( $prev >= 0 && is_array( $tokens[ $prev ] ) && in_array( $tokens[ $prev ][0], array( T_OBJECT_OPERATOR, T_DOUBLE_COLON, T_FUNCTION ), true ) ) {
				continue;
			}
			$j = $i + 1;
			while ( $j < $n && is_array( $tokens[ $j ] ) && T_WHITESPACE === $tokens[ $j ][0] ) {
				++$j;
			}
			if ( '(' !== $tokens[ $j ] ) {
				continue;
			}
			// Split the arguments at top-level commas.
			$args  = array( array() );
			$depth = 0;
			for ( ++$j; $j < $n; $j++ ) {
				$t = $tokens[ $j ];
				if ( in_array( $t, array( '(', '[', '{' ), true ) ) {
					++$depth;
				} elseif ( in_array( $t, array( ')', ']', '}' ), true ) ) {
					if ( 0 === $depth ) {
						break;
					}
					--$depth;
				} elseif ( ',' === $t && 0 === $depth ) {
					$args[] = array();
					continue;
				}
				if ( is_array( $t ) && in_array( $t[0], array( T_WHITESPACE, T_COMMENT ), true ) ) {
					continue;
				}
				$args[ count( $args ) - 1 ][] = $t;
			}
			$where = $rel( $file ) . ':' . $tok[2];
			$entry = array(
				'msgid'   => null,
				'plural'  => null,
				'context' => null,
				'ref'     => $where,
				'comment' => ( '' !== $comment && $tok[2] - $cline <= 3 ) ? $comment : '',
			);
			$domain = null;
			foreach ( $functions[ $tok[1] ] as $k => $role ) {
				if ( null === $role ) {
					continue;
				}
				$a     = $args[ $k ] ?? array();
				$value = ( 1 === count( $a ) && is_array( $a[0] ) && T_CONSTANT_ENCAPSED_STRING === $a[0][0] ) ? ltrpay_literal( $a[0][1] ) : null;
				if ( null === $value ) {
					$errors[] = $where . ': ' . $tok[1] . ' needs a plain string as its ' . $role;
					continue 2;
				}
				if ( 'domain' === $role ) {
					$domain = $value;
				} elseif ( 'text' === $role ) {
					$entry['msgid'] = $value;
				} else {
					$entry[ $role ] = $value;
				}
			}
			if ( 'lataris-pay' !== $domain ) {
				$errors[] = $where . ': text domain must be lataris-pay';
				continue;
			}
			if ( preg_match( '/%[a-z]/', $entry['msgid'] ) && preg_match_all( '/%[a-z]/', $entry['msgid'] ) > 1 ) {
				$errors[] = $where . ': several placeholders must be numbered (%1$s, %2$s)';
			}
			if ( preg_match( '/%(\d\$)?[sd]/', $entry['msgid'] ) && '' === $entry['comment'] ) {
				$errors[] = $where . ': a string with placeholders needs a translators: comment';
			}
			$out[]   = $entry;
			$comment = '';
		}
	}
	return $out;
}

/**
 * A PO string.
 *
 * @param string $s Text.
 */
function ltrpay_po( string $s ): string {
	return '"' . strtr( $s, array( '\\' => '\\\\', '"' => '\\"', "\n" => '\\n', "\t" => '\\t' ) ) . '"';
}

/**
 * The .pot text.
 *
 * @param string[] $errors Problems found.
 */
function ltrpay_pot( array &$errors ): string {
	$header = (string) file_get_contents( LTRPAY_PLUGIN . '/lataris-pay.php' );
	preg_match( '/^\s*\*\s*Plugin Name:\s*(.+)$/m', $header, $name );
	preg_match( '/^\s*\*\s*Description:\s*(.+)$/m', $header, $desc );
	preg_match( '/^\s*\*\s*Version:\s*(.+)$/m', $header, $ver );
	$entries = array(
		array( 'msgid' => trim( $name[1] ), 'plural' => null, 'context' => null, 'ref' => 'lataris-pay.php', 'comment' => 'Plugin Name of the plugin' ),
		array( 'msgid' => trim( $desc[1] ), 'plural' => null, 'context' => null, 'ref' => 'lataris-pay.php', 'comment' => 'Description of the plugin' ),
	);
	$entries = array_merge( $entries, ltrpay_scan( $errors ) );

	// Merge repeats: one entry per (context, msgid), references and comments gathered.
	$merged = array();
	foreach ( $entries as $e ) {
		$key = ( $e['context'] ?? '' ) . "\4" . $e['msgid'];
		if ( ! isset( $merged[ $key ] ) ) {
			$merged[ $key ] = $e + array(
				'refs'     => array(),
				'comments' => array(),
			);
		}
		$merged[ $key ]['refs'][] = $e['ref'];
		if ( '' !== $e['comment'] && ! in_array( $e['comment'], $merged[ $key ]['comments'], true ) ) {
			$merged[ $key ]['comments'][] = $e['comment'];
		}
	}

	$o  = "# Copyright (C) 2026 The Lataris developers\n";
	$o .= "# This file is distributed under the GPLv2 or later.\n";
	$o .= "msgid \"\"\nmsgstr \"\"\n";
	$o .= ltrpay_po( 'Project-Id-Version: Lataris Pay for WooCommerce ' . trim( $ver[1] ) . "\n" ) . "\n";
	$o .= ltrpay_po( "MIME-Version: 1.0\n" ) . "\n";
	$o .= ltrpay_po( "Content-Type: text/plain; charset=UTF-8\n" ) . "\n";
	$o .= ltrpay_po( "Content-Transfer-Encoding: 8bit\n" ) . "\n";
	$o .= ltrpay_po( "Language: \n" ) . "\n";
	$o .= ltrpay_po( "X-Domain: lataris-pay\n" ) . "\n";
	foreach ( $merged as $e ) {
		$o .= "\n";
		foreach ( $e['comments'] as $c ) {
			$o .= '#. ' . $c . "\n";
		}
		$o .= '#: ' . implode( ' ', $e['refs'] ) . "\n";
		if ( preg_match( '/%(\d\$)?[sd]/', $e['msgid'] ) ) {
			$o .= "#, php-format\n";
		}
		if ( null !== $e['context'] ) {
			$o .= 'msgctxt ' . ltrpay_po( $e['context'] ) . "\n";
		}
		$o .= 'msgid ' . ltrpay_po( $e['msgid'] ) . "\n";
		if ( null !== $e['plural'] ) {
			$o .= 'msgid_plural ' . ltrpay_po( $e['plural'] ) . "\nmsgstr[0] \"\"\nmsgstr[1] \"\"\n";
		} else {
			$o .= "msgstr \"\"\n";
		}
	}
	return $o;
}

if ( realpath( $_SERVER['SCRIPT_FILENAME'] ?? '' ) === realpath( __FILE__ ) ) {
	$errors = array();
	$pot    = ltrpay_pot( $errors );
	foreach ( $errors as $e ) {
		fwrite( STDERR, $e . "\n" );
	}
	if ( $errors ) {
		exit( 1 );
	}
	$path = LTRPAY_PLUGIN . '/languages/lataris-pay.pot';
	if ( in_array( '--check', $argv, true ) ) {
		$same = is_file( $path ) && file_get_contents( $path ) === $pot;
		fwrite( STDOUT, $same ? "lataris-pay.pot is current\n" : "lataris-pay.pot is out of date: run php plugins/woocommerce/tools/make-pot.php\n" );
		exit( $same ? 0 : 1 );
	}
	file_put_contents( $path, $pot );
	fwrite( STDOUT, 'wrote ' . substr_count( $pot, "\nmsgid \"" ) - 1 . " strings\n" );
}
