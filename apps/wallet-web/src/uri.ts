// Payment requests (SPEC [WAL-8]): `lataris:<address>?amount=<LTR>&label=<text>&message=<text>`.
// The same rules as the wallet service's parser (crates/ltr-wallet/src/payreq.rs): amounts are
// exact (bigint units), text is percent-decoded UTF-8, `req-` parameters make the link invalid, and
// the address must be for this wallet's network. The service still checks the address itself
// (checksum included) before anything is paid.

import { networkName } from "@ltr/ui-kit";
import { parseCoins, unitsToCoins } from "./amount";
import { t as tr } from "./i18n/t";

export const SCHEME = "lataris";
/** The scheme a browser hands to the wallet it registered for payment links (Settings, "Open payment
 * links with this wallet"): a browser allows only `web+` names for a web page. The link after it is a
 * `lataris:` link in every way. */
export const WEB_SCHEME = `web+${SCHEME}`;
/** The longest link the parsers read, in UTF-8 bytes (as the service measures it). */
export const MAX_URI_LEN = 4096;
export const MAX_TEXT_CHARS = 256;

/** Address prefixes (bech32m human-readable parts) by network (SPEC [ADDR-1]). */
export const HRP: Record<string, string> = { main: "lt", devnet: "tlt", regtest: "rlt" };

export interface PaymentRequest {
  address: string;
  /** Exact decimal of LTR, shortest form (`"1.5"`). */
  amount?: string;
  label?: string;
  message?: string;
}

export type ParsedUri = { ok: true; request: PaymentRequest } | { ok: false; error: string };

/** `text`'s length in UTF-8 bytes. */
export function byteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** True when a link is longer than the parsers (this one and the service's) read. */
export function uriTooLong(uri: string): boolean {
  return byteLength(uri) > MAX_URI_LEN;
}

/**
 * The payment link in a page address's query (`/send?uri=lataris:…`), or `null`. The link is the
 * rest of the query after `uri=`, taken as it is written: a link's own `&`-separated parameters and
 * `%` escapes are not split or decoded by the page's query. A link percent-encoded as a whole
 * (`uri=lataris%3A…`, as `encodeURIComponent` makes it) is decoded once.
 */
export function uriFromSearch(search: string): string | null {
  const query = search.startsWith("?") ? search.slice(1) : search;
  const at = /(?:^|&)uri=/.exec(query);
  if (!at) return null;
  const raw = query.slice(at.index + at[0].length);
  if (isUri(raw)) return raw;
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

/** The length of the scheme and its colon at the start of a payment link (`lataris:` or `web+lataris:`),
 * or 0 when `text` is not one. */
function schemeLength(text: string): number {
  const head = text.trim().toLowerCase();
  for (const scheme of [WEB_SCHEME, SCHEME]) if (head.startsWith(`${scheme}:`)) return scheme.length + 1;
  return 0;
}

/** True when `text` is meant as a payment link (it may still be invalid). */
export function isUri(text: string): boolean {
  return schemeLength(text) > 0;
}

/** Percent-encode all but RFC 3986 unreserved characters, as the service does. */
function encode(text: string): string {
  return encodeURIComponent(text).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);
}

export function formatUri(r: PaymentRequest): string {
  const params: string[] = [];
  if (r.amount) {
    const p = parseCoins(r.amount);
    params.push(`amount=${p.ok ? unitsToCoins(p.units) : r.amount}`);
  }
  if (r.label) params.push(`label=${encode(r.label)}`);
  if (r.message) params.push(`message=${encode(r.message)}`);
  return `${SCHEME}:${r.address}${params.length ? `?${params.join("&")}` : ""}`;
}

const decoder = new TextDecoder("utf-8", { fatal: true });

/** `%XX` decoded as UTF-8; `+` stays a plus sign. `null` when malformed. */
function decode(raw: string): string | null {
  const input = new TextEncoder().encode(raw);
  const bytes: number[] = [];
  const PERCENT = 0x25;
  for (let i = 0; i < input.length; ) {
    const b = input[i] ?? 0;
    if (b === PERCENT) {
      const hex = String.fromCharCode(input[i + 1] ?? 0, input[i + 2] ?? 0);
      if (!/^[0-9a-fA-F]{2}$/.test(hex)) return null;
      bytes.push(parseInt(hex, 16));
      i += 3;
    } else {
      bytes.push(b);
      i += 1;
    }
  }
  try {
    return decoder.decode(new Uint8Array(bytes));
  } catch {
    return null;
  }
}

// Control characters, and the bidirectional controls (Unicode Bidi_Control) that can show text in
// another order than stored: the marks U+061C, U+200E and U+200F, the embeddings and overrides
// U+202A–U+202E, and the isolates U+2066–U+2069.
const FORBIDDEN = /[\p{Cc}\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;

/** A label or message: `undefined` when empty, an error string when not allowed. */
export function checkText(what: string, text: string): { ok: true; text?: string } | { ok: false; error: string } {
  if (text === "") return { ok: true };
  if ([...text].length > MAX_TEXT_CHARS) return { ok: false, error: tr("uri.the_what_is_longer_than_max", { what, MAX_TEXT_CHARS }) };
  if (FORBIDDEN.test(text)) return { ok: false, error: tr("uri.the_what_contains_control_or_text", { what }) };
  return { ok: true, text };
}

const KNOWN = ["amount", "label", "message"] as const;

function networkOf(address: string): string | null {
  const a = address.toLowerCase();
  // Longest prefix first: "rlt1" and "tlt1" also end in "lt1".
  const known = Object.entries(HRP).sort((x, y) => y[1].length - x[1].length);
  return known.find(([, hrp]) => a.startsWith(`${hrp}1`))?.[0] ?? null;
}

/**
 * A pasted or scanned payment link for `network`. `null` when `text` is not a `lataris:` link at
 * all (it may be a plain address); otherwise the request, or why it is refused.
 */
export function parseUri(text: string, network: string): ParsedUri | null {
  const t = text.trim();
  if (!isUri(t)) return null;
  const fail = (error: string): ParsedUri => ({ ok: false, error: tr("uri.this_payment_link_cannot_be_used", { error }) });
  if (uriTooLong(t)) return fail(tr("uri.it_is_too_long"));
  const rest = t.slice(schemeLength(t));
  const q = rest.indexOf("?");
  let address = q < 0 ? rest : rest.slice(0, q);
  if (!/^[0-9A-Za-z]+$/.test(address)) return fail(tr("uri.it_does_not_hold_an_address"));
  if (address === address.toUpperCase()) address = address.toLowerCase();
  const net = networkOf(address);
  if (net !== network) {
    const here = networkName(network);
    return fail(
      net
        ? tr("uri.it_asks_for_a_payment_on", { net: networkName(net), network: here })
        : tr("uri.the_address_is_not_a_network", { network: here }),
    );
  }
  const out: PaymentRequest = { address };
  const seen = new Set<string>();
  if (q >= 0) {
    for (const pair of rest.slice(q + 1).split("&")) {
      const eq = pair.indexOf("=");
      if (eq < 0) return fail(tr("uri.the_parameter_pair_has_no_value", { pair }));
      const name = pair.slice(0, eq);
      if (name.toLowerCase().startsWith("req-")) return fail(tr("uri.it_requires_name_which_this_wallet", { name }));
      const key = KNOWN.find((k) => k === name);
      if (key === undefined) continue;
      if (seen.has(key)) return fail(tr("uri.key_is_given_twice", { key }));
      seen.add(key);
      const value = decode(pair.slice(eq + 1));
      if (value === null) return fail(tr("uri.the_key_is_not_correctly_encoded", { key }));
      if (key === "amount") {
        // The service's amount syntax exactly: no sign, exponent, or bare decimal point.
        if (!/^\d{1,9}(\.\d{1,8})?$/.test(value)) return fail(tr("uri.the_amount_must_be_a_number"));
        const p = parseCoins(value);
        if (!p.ok) return fail(tr("uri.the_amount_is_not_allowed_error", { error: p.error }));
        out.amount = p.text;
      } else {
        const c = checkText(key, value);
        if (!c.ok) return fail(c.error);
        if (c.text !== undefined) out[key] = c.text;
      }
    }
  }
  return { ok: true, request: out };
}
