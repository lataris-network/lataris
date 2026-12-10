// Payment links (SPEC [WAL-8]): `lataris:<address>?amount=<LTR>&label=<text>&message=<text>`.
// The same steps, in the same order, as `PaymentUri::parse` and its `Display` in
// crates/ltr-wallet/src/payreq.rs, so a link one accepts the other accepts, and the canonical text
// is byte for byte the same. Test vectors: vectors/wal8.json (copied from the Rust tests, which
// do not read it yet: a change to payreq.rs must be copied there by hand).

import { formatLtr, MAX_MONEY, parseLtr } from "./amount.js";
import { parseAddress } from "./address.js";
import { AddressError, AmountError, PaymentUriError, TextError } from "./errors.js";
import type { Network } from "./network.js";

/** The URI scheme (compared without regard to ASCII case). */
export const URI_SCHEME = "lataris";
/** The longest link the wallets read, in UTF-8 bytes. */
export const MAX_URI_LEN = 4_096;
/** The longest label or message, in characters (Unicode code points). */
export const MAX_TEXT_CHARS = 256;

/** What a payment link asks for. */
export interface PaymentRequest {
  /** The address, canonical (lowercase) once parsed. */
  address: string;
  /** The exact amount, in units. */
  amount?: bigint;
  /** Who or what the payment is for: shown to the payer, never trusted. */
  label?: string;
  /** A note from the payee: shown, never trusted. */
  message?: string;
}

// Rust's `str::trim` removes Unicode White_Space, which is not JavaScript's `trim` set (Rust trims
// U+0085 and keeps U+FEFF; JavaScript does the opposite).
const WS = "\\t-\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const TRIM = new RegExp(`^[${WS}]+|[${WS}]+$`, "g");

/** `text` without leading and trailing Unicode White_Space, as Rust's `str::trim`. */
export function trimWhiteSpace(text: string): string {
  return text.replace(TRIM, "");
}

const encoder = new TextEncoder();
// `ignoreBOM: true` keeps a leading U+FEFF in the text, as Rust's `String::from_utf8` does.
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** `text`'s length in UTF-8 bytes. */
export function utf8Length(text: string): number {
  return encoder.encode(text).length;
}

function asciiLower(text: string): string {
  return text.replace(/[A-Z]/g, (c) => c.toLowerCase());
}

const LONE_SURROGATE = /\p{Cs}/u;

/** Control characters (Unicode Cc) and the text-direction controls (Unicode Bidi_Control). */
const FORBIDDEN = /[\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;

/**
 * A label or message checked as the services check it: `undefined` when empty; `TextError` when
 * longer than 256 characters or holding control or text-direction characters (U+061C, U+200E,
 * U+200F, U+202A–U+202E, U+2066–U+2069), which can make text display in another order than stored.
 */
export function checkText(field: string, text: string): string | undefined {
  if (text === "") return undefined;
  if ([...text].length > MAX_TEXT_CHARS) {
    throw new TextError("length", field, `the ${field} is longer than ${MAX_TEXT_CHARS} characters`);
  }
  if (FORBIDDEN.test(text) || LONE_SURROGATE.test(text)) {
    throw new TextError("characters", field, `the ${field} contains control or text-direction characters`);
  }
  return text;
}

/** `%XX` escapes decoded into UTF-8 text; `+` stays a plus sign (RFC 3986, not form encoding). */
function percentDecode(raw: string, key: string): string {
  const bytes = encoder.encode(raw);
  const out: number[] = [];
  const isHex = (b: number | undefined) =>
    b !== undefined && ((b >= 0x30 && b <= 0x39) || (b >= 0x41 && b <= 0x46) || (b >= 0x61 && b <= 0x66));
  for (let i = 0; i < bytes.length; ) {
    const b = bytes[i] ?? 0;
    if (b === 0x25) {
      const h = bytes[i + 1];
      const l = bytes[i + 2];
      if (!isHex(h) || !isHex(l)) {
        throw new PaymentUriError("encoding", "a % must be followed by two hex digits", { key });
      }
      out.push(Number.parseInt(String.fromCharCode(h ?? 0, l ?? 0), 16));
      i += 3;
    } else {
      out.push(b);
      i += 1;
    }
  }
  try {
    return decoder.decode(Uint8Array.from(out));
  } catch (cause) {
    throw new PaymentUriError("encoding", "percent-encoded text is not UTF-8", { key, cause });
  }
}

/** Percent-encode every UTF-8 byte except the RFC 3986 unreserved characters `A–Z a–z 0–9 - . _ ~`. */
export function percentEncode(text: string): string {
  let out = "";
  for (const b of encoder.encode(text)) {
    const c = String.fromCharCode(b);
    out += /[A-Za-z0-9\-._~]/.test(c) ? c : `%${b.toString(16).toUpperCase().padStart(2, "0")}`;
  }
  return out;
}

/** True when `text` is meant as a payment link (its scheme is `lataris:`); it may still be invalid. */
export function isPaymentUri(text: string): boolean {
  const s = trimWhiteSpace(text);
  const colon = s.indexOf(":");
  return colon >= 0 && asciiLower(s.slice(0, colon)) === URI_SCHEME;
}

const KEYS = ["amount", "label", "message"] as const;

/**
 * Parse a payment link for `network` ([WAL-8]). Throws `PaymentUriError` (its `reason` says why;
 * `cause` holds an `AddressError`, `AmountError` or `TextError`) for: another scheme; a link longer
 * than 4,096 bytes; an address that is invalid or for another network (never "converted"); a
 * parameter without `=`; `amount`, `label` or `message` given twice; bad `%` escapes or UTF-8; an
 * amount that is malformed, zero or above 21,000,000 LTR; a label or message `checkText` refuses;
 * any parameter whose name starts with `req-` (in any case: none is understood). Other parameters
 * are ignored. Surrounding white space is ignored.
 */
export function parsePaymentUri(text: string, network: Network): PaymentRequest {
  const s = trimWhiteSpace(text);
  if (LONE_SURROGATE.test(s)) throw new PaymentUriError("encoding", "the link is not valid text");
  if (utf8Length(s) > MAX_URI_LEN) throw new PaymentUriError("length", `longer than ${MAX_URI_LEN} bytes`);
  const colon = s.indexOf(":");
  if (colon < 0 || asciiLower(s.slice(0, colon)) !== URI_SCHEME) {
    throw new PaymentUriError("scheme", "not a lataris: URI");
  }
  const rest = s.slice(colon + 1);
  const q = rest.indexOf("?");
  const addressText = q < 0 ? rest : rest.slice(0, q);
  let address: string;
  try {
    address = parseAddress(addressText, network).address;
  } catch (cause) {
    const why = cause instanceof AddressError ? cause.message : "invalid";
    throw new PaymentUriError("address", `address: ${why}`, { cause });
  }
  const out: PaymentRequest = { address };
  if (q < 0) return out;
  const seen = new Set<string>();
  for (const pair of rest.slice(q + 1).split("&")) {
    const eq = pair.indexOf("=");
    if (eq < 0) throw new PaymentUriError("parameter", `parameter ${JSON.stringify(pair)} has no '='`);
    const name = pair.slice(0, eq);
    const key = KEYS.find((k) => k === name);
    if (key === undefined) {
      if (asciiLower(name).startsWith("req-")) {
        throw new PaymentUriError(
          "required",
          `it requires ${JSON.stringify(name)}, which this wallet does not understand`,
          { key: name },
        );
      }
      continue;
    }
    if (seen.has(key)) throw new PaymentUriError("duplicate", `${key} is given twice`, { key });
    seen.add(key);
    const value = percentDecode(pair.slice(eq + 1), key);
    if (key === "amount") {
      let units: bigint;
      try {
        units = parseLtr(value);
      } catch (cause) {
        throw new PaymentUriError("amount", "amount must be a decimal number of LTR with at most 8 decimals", {
          key,
          cause,
        });
      }
      if (units === 0n) {
        throw new PaymentUriError("amount", "amount must be more than zero", {
          key,
          cause: new AmountError("zero", "the amount must be more than zero"),
        });
      }
      out.amount = units;
    } else {
      let checked: string | undefined;
      try {
        checked = checkText(key, value);
      } catch (cause) {
        throw new PaymentUriError("text", cause instanceof TextError ? cause.message : `bad ${key}`, { key, cause });
      }
      if (checked !== undefined) out[key] = checked;
    }
  }
  return out;
}

/**
 * The canonical link: lowercase scheme and address, then `amount` (shortest decimal), `label` and
 * `message` (percent-encoded), each only when present, exactly as the wallet service writes it.
 * With `network`, the address must be for that network. Throws `AddressError`, `AmountError`
 * (zero or above 21,000,000 LTR), `TextError`, or `PaymentUriError` with reason `length` when the
 * link would be longer than 4,096 bytes (which wallets refuse to read: 256 characters of
 * non-Latin text can encode to 2,304 bytes).
 */
export function formatPaymentUri(request: PaymentRequest, network?: Network): string {
  const { address } = parseAddress(request.address, network);
  let out = `${URI_SCHEME}:${address}`;
  let sep = "?";
  const put = (key: string, value: string) => {
    out += `${sep}${key}=${value}`;
    sep = "&";
  };
  if (request.amount !== undefined) {
    if (typeof request.amount !== "bigint") throw new AmountError("type", "amount must be bigint units");
    if (request.amount <= 0n) throw new AmountError("zero", "the amount must be more than zero");
    if (request.amount > MAX_MONEY) throw new AmountError("range", "more than 21,000,000 LTR");
    put("amount", formatLtr(request.amount));
  }
  const label = request.label === undefined ? undefined : checkText("label", request.label);
  if (label !== undefined) put("label", percentEncode(label));
  const message = request.message === undefined ? undefined : checkText("message", request.message);
  if (message !== undefined) put("message", percentEncode(message));
  const len = utf8Length(out);
  if (len > MAX_URI_LEN) {
    throw new PaymentUriError(
      "length",
      `the label and message make the payment link ${len} bytes long once encoded; at most ${MAX_URI_LEN} are allowed`,
    );
  }
  return out;
}
