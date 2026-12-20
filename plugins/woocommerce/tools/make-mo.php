<?php
/**
 * Compiles languages/lataris-pay-<locale>.po into languages/lataris-pay-<locale>.mo, with PHP alone
 * (no gettext programs needed). Usage, from the repository root:
 *
 *     php plugins/woocommerce/tools/make-mo.php          # write every .mo
 *     php plugins/woocommerce/tools/make-mo.php --check  # exit 1 if a .mo is not what its .po gives
 *
 * The output is the same for the same .po: the header entry first (msgid ""), then the entries
 * sorted by their original text (byte order, a context before its text as "context EOT text"), no
 * hash table, no dates. An entry that is fuzzy or has an empty translation is refused, since a
 * shipped translation is complete; so is a .po with a repeated entry.
 *
 * @package LatarisPay
 */

if ( PHP_SAPI !== 'cli' ) {
	exit( 1 );
}

/** The languages folder. */
const LTRPAY_LANGUAGES = __DIR__ . '/../lataris-pay/languages';

/**
 * Value of one quoted .po string (the text between the quotes, escapes undone).
 *
 * @param string $q A line's quoted part, quotes included.
 * @return string|null Null when it is not a well-formed quoted string.
 */
function ltrpay_po_unquote( string $q ): ?string {
	$q = trim( $q );
	if ( strlen( $q ) < 2 || '"' !== $q[0] || '"' !== substr( $q, -1 ) ) {
		return null;
	}
	$inner = substr( $q, 1, -1 );
	if ( preg_match( '/(?<!\\\\)(\\\\\\\\)*"/', $inner ) ) {
		return null; // An unescaped quote inside.
	}
	return preg_replace_callback(
		'/\\\\(.)/s',
		static function ( array $m ): string {
			$map = array(
				'n'  => "\n",
				't'  => "\t",
				'r'  => "\r",
				'"'  => '"',
				'\\' => '\\',
			);
			return $map[ $m[1] ] ?? $m[0];
		},
		$inner
	);
}

/**
 * Parse a .po file.
 *
 * @param string   $po     File text.
 * @param string[] $errors Filled with what is wrong.
 * @return array<int,array{ctxt:?string,id:string,plural:?string,str:string[],fuzzy:bool}> Entries in file order, the header first.
 */
function ltrpay_po_parse( string $po, array &$errors ): array {
	$entries = array();
	$cur     = null;
	$field   = null;
	$seen_id = false;
	$flags   = array();
	$flush   = static function () use ( &$entries, &$cur, &$flags, &$field, &$seen_id ): void {
		if ( null !== $cur ) {
			$cur['fuzzy'] = in_array( 'fuzzy', $flags, true );
			$entries[]    = $cur;
		}
		$cur     = null;
		$flags   = array();
		$field   = null;
		$seen_id = false;
	};
	foreach ( preg_split( '/\r?\n/', $po ) as $n => $line ) {
		$ln = $n + 1;
		if ( '' === trim( $line ) ) {
			$flush();
			continue;
		}
		if ( '#' === $line[0] ) {
			if ( null !== $cur && null !== $field ) {
				$flush(); // A comment after the strings starts the next entry.
			}
			if ( 0 === strpos( $line, '#,' ) ) {
				foreach ( explode( ',', substr( $line, 2 ) ) as $f ) {
					$flags[] = trim( $f );
				}
			}
			continue;
		}
		if ( '"' === $line[0] ) {
			$s = ltrpay_po_unquote( $line );
			if ( null === $cur || null === $field || null === $s ) {
				$errors[] = 'line ' . $ln . ': a stray or malformed string';
				continue;
			}
			if ( 'ctxt' === $field ) {
				$cur['ctxt'] .= $s;
			} elseif ( 'id' === $field ) {
				$cur['id'] .= $s;
			} elseif ( 'plural' === $field ) {
				$cur['plural'] .= $s;
			} else {
				$cur['str'][ $field ] .= $s;
			}
			continue;
		}
		if ( ! preg_match( '/^(msgctxt|msgid_plural|msgid|msgstr)(?:\[(\d+)\])?\s+(".*")\s*$/', $line, $m ) ) {
			$errors[] = 'line ' . $ln . ': not understood: ' . $line;
			continue;
		}
		$s = ltrpay_po_unquote( $m[3] );
		if ( null === $s ) {
			$errors[] = 'line ' . $ln . ': a malformed string';
			continue;
		}
		$kw = $m[1];
		if ( 'msgctxt' === $kw || 'msgid' === $kw ) {
			if ( null !== $cur && ( 'msgctxt' === $kw ? $seen_id || null !== $cur['ctxt'] : $seen_id ) ) {
				$flush(); // No blank line between two entries.
				$seen_id = false;
			}
			if ( null === $cur ) {
				$cur = array(
					'ctxt'   => null,
					'id'     => '',
					'plural' => null,
					'str'    => array(),
					'fuzzy'  => false,
				);
			}
		}
		if ( null === $cur ) {
			$errors[] = 'line ' . $ln . ': ' . $kw . ' outside an entry';
			continue;
		}
		if ( 'msgctxt' === $kw ) {
			$cur['ctxt'] = $s;
			$field       = 'ctxt';
		} elseif ( 'msgid' === $kw ) {
			$cur['id'] = $s;
			$field     = 'id';
			$seen_id   = true;
		} elseif ( 'msgid_plural' === $kw ) {
			$cur['plural'] = $s;
			$field         = 'plural';
		} else {
			$i                = '' === $m[2] ? 0 : (int) $m[2];
			$cur['str'][ $i ] = $s;
			$field            = $i;
		}
	}
	$flush();
	return $entries;
}

/**
 * The key an entry has in a .mo: "context EOT id", with the plural form after a NUL.
 *
 * @param array $e Entry.
 */
function ltrpay_mo_key( array $e ): string {
	$k = ( null !== $e['ctxt'] ? $e['ctxt'] . "\x04" : '' ) . $e['id'];
	return null !== $e['plural'] ? $k . "\0" . $e['plural'] : $k;
}

/**
 * The pairs (key => translation) a .po gives, refusing what a shipped translation must not have.
 *
 * @param string   $po     File text.
 * @param string[] $errors Filled with what is wrong.
 * @return array<string,string>
 */
function ltrpay_po_pairs( string $po, array &$errors ): array {
	$pairs = array();
	foreach ( ltrpay_po_parse( $po, $errors ) as $e ) {
		$key = ltrpay_mo_key( $e );
		$name = '' === $e['id'] && null === $e['ctxt'] ? 'the header' : '"' . $e['id'] . '"';
		if ( isset( $pairs[ $key ] ) ) {
			$errors[] = $name . ' appears twice';
			continue;
		}
		if ( $e['fuzzy'] ) {
			$errors[] = $name . ' is fuzzy';
		}
		if ( null !== $e['plural'] ) {
			ksort( $e['str'] );
			if ( array_keys( $e['str'] ) !== range( 0, count( $e['str'] ) - 1 ) ) {
				$errors[] = $name . ' has missing msgstr[] forms';
			}
		} elseif ( array( 0 ) !== array_keys( $e['str'] ) ) {
			$errors[] = $name . ' has no single msgstr';
		}
		foreach ( $e['str'] as $s ) {
			if ( '' === $s ) {
				$errors[] = $name . ' has an empty translation';
			}
		}
		$pairs[ $key ] = implode( "\0", $e['str'] );
	}
	if ( ! isset( $pairs[''] ) ) {
		$errors[] = 'there is no header entry';
	}
	return $pairs;
}

/**
 * Build a .mo from pairs: little-endian, revision 0, no hash table, sorted by key.
 *
 * @param array<string,string> $pairs Key => translation.
 */
function ltrpay_mo_build( array $pairs ): string {
	$keys = array_map( 'strval', array_keys( $pairs ) );
	sort( $keys, SORT_STRING );
	$n     = count( $keys );
	$ids   = '';
	$strs  = '';
	$idt   = array();
	$strt  = array();
	foreach ( $keys as $k ) {
		$idt[]  = array( strlen( $k ), strlen( $ids ) );
		$ids   .= $k . "\0";
		$v      = $pairs[ $k ];
		$strt[] = array( strlen( $v ), strlen( $strs ) );
		$strs  .= $v . "\0";
	}
	$ids_at  = 28 + 16 * $n;
	$strs_at = $ids_at + strlen( $ids );
	$out     = pack( 'V7', 0x950412de, 0, $n, 28, 28 + 8 * $n, 0, 28 + 16 * $n );
	foreach ( $idt as $t ) {
		$out .= pack( 'V2', $t[0], $ids_at + $t[1] );
	}
	foreach ( $strt as $t ) {
		$out .= pack( 'V2', $t[0], $strs_at + $t[1] );
	}
	return $out . $ids . $strs;
}

/**
 * Read a .mo back into pairs (little- or big-endian).
 *
 * @param string   $mo     File bytes.
 * @param string[] $errors Filled with what is wrong.
 * @return array<string,string>
 */
function ltrpay_mo_read( string $mo, array &$errors ): array {
	if ( strlen( $mo ) < 28 ) {
		$errors[] = 'the .mo is too short';
		return array();
	}
	$magic = unpack( 'V', substr( $mo, 0, 4 ) )[1];
	if ( 0x950412de === $magic ) {
		$fmt = 'V';
	} elseif ( 0xde120495 === $magic ) {
		$fmt = 'N';
	} else {
		$errors[] = 'the .mo has a wrong magic number';
		return array();
	}
	$h     = unpack( $fmt . '6', substr( $mo, 4, 24 ) );
	$count = $h[2];
	$ido   = $h[3];
	$stro  = $h[4];
	$pairs = array();
	for ( $i = 0; $i < $count; $i++ ) {
		$a = unpack( $fmt . '2', substr( $mo, $ido + 8 * $i, 8 ) );
		$b = unpack( $fmt . '2', substr( $mo, $stro + 8 * $i, 8 ) );
		if ( $a[2] + $a[1] >= strlen( $mo ) + 1 || $b[2] + $b[1] >= strlen( $mo ) + 1 ) {
			$errors[] = 'an entry points past the end of the .mo';
			return $pairs;
		}
		$pairs[ substr( $mo, $a[2], $a[1] ) ] = substr( $mo, $b[2], $b[1] );
	}
	return $pairs;
}

/**
 * Every .po of the plugin with the .mo beside it.
 *
 * @return array<string,string> .po path => .mo path
 */
function ltrpay_po_files(): array {
	$out = array();
	$po  = glob( LTRPAY_LANGUAGES . '/lataris-pay-*.po' );
	sort( $po );
	foreach ( $po as $f ) {
		$out[ $f ] = substr( $f, 0, -3 ) . '.mo';
	}
	return $out;
}

if ( realpath( $_SERVER['SCRIPT_FILENAME'] ?? '' ) === realpath( __FILE__ ) ) {
	$check  = in_array( '--check', $argv, true );
	$failed = false;
	foreach ( ltrpay_po_files() as $po => $mo ) {
		$errors = array();
		$pairs  = ltrpay_po_pairs( (string) file_get_contents( $po ), $errors );
		$bytes  = ltrpay_mo_build( $pairs );
		if ( ! $errors && $check ) {
			$have = is_file( $mo ) ? (string) file_get_contents( $mo ) : '';
			if ( $have !== $bytes ) {
				$errors[] = basename( $mo ) . ' is not what make-mo.php makes from the .po: run php plugins/woocommerce/tools/make-mo.php';
			} else {
				$back = array();
				$read = ltrpay_mo_read( $have, $back );
				$want = $pairs;
				ksort( $want, SORT_STRING );
				ksort( $read, SORT_STRING );
				if ( $back || $read !== $want ) {
					$errors[] = basename( $mo ) . ' does not read back to the pairs of the .po';
				}
			}
		} elseif ( ! $errors ) {
			file_put_contents( $mo, $bytes );
		}
		foreach ( $errors as $e ) {
			fwrite( STDERR, basename( $po ) . ': ' . $e . "\n" );
		}
		$failed = $failed || (bool) $errors;
		if ( ! $errors ) {
			fwrite( STDOUT, basename( $mo ) . ': ' . ( count( $pairs ) - 1 ) . " strings\n" );
		}
	}
	exit( $failed ? 1 : 0 );
}
