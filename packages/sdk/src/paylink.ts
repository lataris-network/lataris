// Signed pay links (docs/PAY.md): the link a shop sends a customer to ltr-walletd's pay page. The
// wallet service checks the same bytes (bins/ltr-walletd/src/pay/link.rs); both run the known
// answers in vectors/pay-link.json.
//
// The signature is lower-case hex HMAC-SHA256, keyed with the pay key's 64 characters as text, of
//   "lataris-pay-link-v1" 0x00, then for units, reference, expires and text (empty when absent):
//   the field's UTF-8 length as four bytes big-endian, then the field.

import { toPositiveUnits, type AmountInput, DUST_LIMIT } from "./amount.js";
import { BrowserCredentialsError, PayLinkError } from "./errors.js";
import { inBrowser } from "./rpc.js";

/** The domain string that starts every signed message. */
export const PAY_LINK_DOMAIN = "lataris-pay-link-v1";
/** The longest reference, in bytes. */
export const MAX_PAY_REFERENCE = 64;
/** The longest text, in characters. */
export const MAX_PAY_TEXT_CHARS = 100;
/** The latest expiry the pay listener accepts, counted from when the link is opened (30 days). */
export const MAX_PAY_LINK_SECONDS = 30 * 86_400;

/** What `signPayLink` needs. */
export interface PayLinkRequest {
  /** The pay listener's public URL, such as `https://pay.example.com` (`--pay-public-url`). */
  baseUrl: string;
  /** The pay key: the 64 hex characters of the wallet service's `pay.key`. Server side only. */
  key: string;
  /** The amount: bigint units, or a decimal string of LTR. */
  amount: AmountInput;
  /** The shop's reference (its order number): 1 to 64 letters, digits or `- _ . : / #`. One invoice per reference. */
  reference: string;
  /** When the link stops working, which is also the invoice's time to pay: a `Date` or Unix seconds. */
  expires: Date | number;
  /** A short note for the customer (at most 100 characters), shown on the page. */
  text?: string;
}

const REFERENCE = /^[A-Za-z0-9\-_.:/#]{1,64}$/;
// Control characters and the text-direction marks the wallet refuses ([WAL-8]).
const FORBIDDEN_TEXT = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;

/** Percent-encode all but the unreserved characters (RFC 3986), as the wallet service writes links. */
function encode(s: string): string {
  return encodeURIComponent(s).replace(/[!'()*]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
}

function checkKey(key: string): void {
  if (!/^[0-9a-f]{64}$/.test(key)) {
    throw new PayLinkError("key", "the pay key is 64 lower-case hex characters (the first line of pay.key)");
  }
}

/** The bytes the signature covers. */
export function payLinkMessage(units: bigint, reference: string, expires: number, text?: string): Uint8Array<ArrayBuffer> {
  const enc = new TextEncoder();
  const fields = [String(units), reference, String(expires), text ?? ""].map((f) => enc.encode(f));
  const domain = enc.encode(PAY_LINK_DOMAIN);
  const out = new Uint8Array(domain.length + 1 + fields.reduce((n, f) => n + 4 + f.length, 0));
  out.set(domain, 0);
  let at = domain.length + 1;
  for (const f of fields) {
    new DataView(out.buffer).setUint32(at, f.length, false);
    out.set(f, at + 4);
    at += 4 + f.length;
  }
  return out;
}

function hex(bytes: ArrayBuffer): string {
  return Array.from(new Uint8Array(bytes), (b) => b.toString(16).padStart(2, "0")).join("");
}

/**
 * A signed pay link for `ltr-walletd --pay-bind` (docs/PAY.md): opening it makes the invoice for
 * `reference` (or shows the one it already has) and leads to its payment page. Runs on a server
 * (Node 22 or later, Deno, Bun, a worker of your own): the pay key never belongs in a browser, so a
 * call from one throws `BrowserCredentialsError`. Throws `PayLinkError` or `AmountError` for a field
 * the pay listener would refuse.
 */
export async function signPayLink(req: PayLinkRequest): Promise<string> {
  if (inBrowser()) {
    throw new BrowserCredentialsError("the pay key signs links on the shop's server: never give it to a browser");
  }
  checkKey(req.key);
  const units = toPositiveUnits(req.amount);
  if (units < DUST_LIMIT) throw new PayLinkError("amount", `the amount is below the dust limit (${DUST_LIMIT} units)`);
  if (!REFERENCE.test(req.reference)) {
    throw new PayLinkError("reference", "the reference is 1 to 64 letters, digits or - _ . : / #");
  }
  const expires = req.expires instanceof Date ? Math.floor(req.expires.getTime() / 1000) : req.expires;
  if (!Number.isSafeInteger(expires) || expires <= 0) {
    throw new PayLinkError("expires", "expires is a Date or whole Unix seconds");
  }
  const text = req.text;
  if (text !== undefined) {
    if (text === "") throw new PayLinkError("text", "leave text out rather than give it empty");
    if ([...text].length > MAX_PAY_TEXT_CHARS) throw new PayLinkError("text", `the text is longer than ${MAX_PAY_TEXT_CHARS} characters`);
    if (FORBIDDEN_TEXT.test(text)) throw new PayLinkError("text", "the text contains control or text-direction characters");
  }
  let base: URL;
  try {
    base = new URL(req.baseUrl);
  } catch {
    throw new PayLinkError("baseUrl", "baseUrl is not a URL");
  }
  if (base.protocol !== "https:" && base.protocol !== "http:") throw new PayLinkError("baseUrl", "baseUrl is http or https");
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(req.key), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const message = payLinkMessage(units, req.reference, expires, text);
  const sig = hex(await crypto.subtle.sign("HMAC", key, message));
  let query = `v=1&units=${units}&ref=${encode(req.reference)}&exp=${expires}`;
  if (text !== undefined) query += `&text=${encode(text)}`;
  query += `&sig=${sig}`;
  return `${base.origin}/pay?${query}`;
}
