// Payment links ([WAL-8]): the same cases as the Rust parser's tests in
// crates/ltr-wallet/src/payreq.rs, copied into vectors/wal8.json (the Rust tests do not read it
// yet), plus the cases built by repetition there (long text, long links).

import { describe, expect, it } from "vitest";
import { AmountError, PaymentUriError, TextError } from "./errors.js";
import type { Network } from "./network.js";
import { fill, WAL8 } from "./test-util.js";
import { checkText, formatPaymentUri, isPaymentUri, MAX_TEXT_CHARS, MAX_URI_LEN, parsePaymentUri, trimWhiteSpace } from "./uri.js";

const A = WAL8.addresses.A;
const NET: Network = "regtest";

function refusal(uri: string, network: Network = NET): PaymentUriError | null {
  try {
    parsePaymentUri(uri, network);
    return null;
  } catch (e) {
    expect(e).toBeInstanceOf(PaymentUriError);
    return e as PaymentUriError;
  }
}

describe("payment links (SPEC [WAL-8]), shared vectors", () => {
  it("accepts every valid vector and writes its canonical form", () => {
    for (const v of WAL8.uris.valid) {
      const network = (v.network ?? NET) as Network;
      const got = parsePaymentUri(fill(v.uri), network);
      const want: Record<string, unknown> = { address: fill(v.request.address) };
      if (v.request.amount !== undefined) want.amount = BigInt(v.request.amount);
      if (v.request.label !== undefined) want.label = v.request.label;
      if (v.request.message !== undefined) want.message = v.request.message;
      expect(got, v.uri).toEqual(want);
      expect(formatPaymentUri(got, network), v.uri).toBe(fill(v.canonical));
      // The canonical form reads back as the same request.
      expect(parsePaymentUri(fill(v.canonical), network)).toEqual(want);
    }
  });

  it("refuses every invalid vector with the expected reason", () => {
    for (const v of WAL8.uris.invalid) {
      const e = refusal(fill(v.uri));
      expect(e?.reason, v.uri).toBe(v.reason);
      if (v.why !== undefined) expect(e?.message, v.uri).toContain(v.why);
    }
  });

  it("says why an amount was refused, with the underlying error", () => {
    const zero = refusal(`lataris:${A}?amount=0`);
    expect(zero?.cause).toBeInstanceOf(AmountError);
    expect((zero?.cause as AmountError).reason).toBe("zero");
    const precise = refusal(`lataris:${A}?amount=0.000000001`);
    expect((precise?.cause as AmountError).reason).toBe("precision");
    expect(refusal(`lataris:${A}?req-x=1`)?.key).toBe("req-x");
  });
});

describe("payment links, cases built by repetition", () => {
  it("limits label and message to 256 characters", () => {
    expect(parsePaymentUri(`lataris:${A}?label=${"x".repeat(MAX_TEXT_CHARS)}`, NET).label).toHaveLength(256);
    expect(refusal(`lataris:${A}?label=${"x".repeat(MAX_TEXT_CHARS + 1)}`)?.reason).toBe("text");
    // Characters, not UTF-16 units: 256 emoji are within the limit.
    expect(checkText("label", "☕".repeat(256))).toHaveLength(256);
    expect(checkText("label", "😀".repeat(256))).toBeDefined();
    expect(() => checkText("label", "😀".repeat(257))).toThrow(TextError);
  });

  it("refuses a link over 4,096 bytes before reading it", () => {
    const e = refusal(`lataris:${A}?x=${"y".repeat(MAX_URI_LEN)}`);
    expect(e?.reason).toBe("length");
    expect(e?.message).toContain("longer than");
  });

  it("will not write a link the parsers would refuse for its length", () => {
    // Review finding in payreq.rs: 256 CJK characters each are within the text limits, but encode
    // to 2,304 bytes each.
    const long = "付".repeat(MAX_TEXT_CHARS);
    expect(checkText("label", long)).toBe(long);
    expect(() => formatPaymentUri({ address: A, amount: 100_000_000n, label: long, message: long })).toThrow(
      /at most 4096/,
    );
    const one = formatPaymentUri({ address: A, amount: 100_000_000n, label: long });
    expect(parsePaymentUri(one, NET)).toEqual({ address: A, amount: 100_000_000n, label: long });
  });
});

describe("payment links, other properties", () => {
  it("checks text as the services do", () => {
    for (const [text, want] of WAL8.text.valid) expect(checkText("label", text)).toBe(want ?? undefined);
    for (const text of WAL8.text.invalid) {
      expect(() => checkText("message", text), JSON.stringify(text)).toThrow(TextError);
    }
    // A lone surrogate is not text (Rust strings cannot hold one).
    expect(() => checkText("label", "a\ud800b")).toThrow(TextError);
  });

  it("trims Unicode White_Space as Rust's str::trim, not JavaScript's trim", () => {
    expect(trimWhiteSpace(" \t\n x \u0085")).toBe("x");
    expect(trimWhiteSpace("\ufeffx")).toBe("\ufeffx");
    expect(refusal(`\ufefflataris:${A}`)?.reason).toBe("scheme");
    expect(parsePaymentUri(`\u0085lataris:${A}\u3000`, NET)).toEqual({ address: A });
  });

  it("refuses to write a zero, negative or oversized amount, or one given as a number", () => {
    expect(() => formatPaymentUri({ address: A, amount: 0n })).toThrow(AmountError);
    expect(() => formatPaymentUri({ address: A, amount: -1n })).toThrow(AmountError);
    expect(() => formatPaymentUri({ address: A, amount: 2_100_000_000_000_001n })).toThrow(AmountError);
    expect(() => formatPaymentUri({ address: A, amount: 1 as unknown as bigint })).toThrow(AmountError);
    expect(() => formatPaymentUri({ address: WAL8.addresses.MAIN }, "regtest")).toThrow(/address is for main/);
  });

  it("tells a link from a plain address", () => {
    expect(isPaymentUri(`LATARIS:${A}`)).toBe(true);
    expect(isPaymentUri(A)).toBe(false);
    expect(isPaymentUri(`othercoin:${A}`)).toBe(false);
  });
});
