import { AuthError, HttpError, RpcCode, RpcError, TransportError } from "@ltr/sdk";
import { describe, expect, it } from "vitest";
import { describeError, invoiceLost, openInvoice, rememberOpenInvoice, unreachable } from "./api";
import { textsFor } from "./i18n/text";

const en = textsFor("en");

describe("the till's connection", () => {
  it("knows when an invoice can no longer be followed", () => {
    // The POS server after a restart, and the wallet for an id it does not have: both -8.
    expect(invoiceLost(new RpcError(RpcCode.INVALID_PARAMETER, "invoice 4 was not made by this point of sale since it started", "getinvoice"))).toBe(true);
    expect(invoiceLost(new RpcError(RpcCode.INVALID_PARAMETER, "no invoice 4", "getinvoice"))).toBe(true);
    // Anything else is a passing failure, retried.
    expect(invoiceLost(new RpcError(RpcCode.INVALID_PARAMETER, "amount too small", "createinvoice"))).toBe(false);
    expect(invoiceLost(new RpcError(RpcCode.WALLET_NOT_FOUND, "no wallet loaded", "getinvoice"))).toBe(false);
    expect(invoiceLost(new AuthError(401, "getinvoice: HTTP 401", ""))).toBe(false);
    expect(invoiceLost(new Error("network"))).toBe(false);
  });

  it("remembers the open invoice for a reload, and forgets it", () => {
    const m = new Map<string, string>();
    const storage = {
      getItem: (k: string) => m.get(k) ?? null,
      setItem: (k: string, v: string) => void m.set(k, v),
      removeItem: (k: string) => void m.delete(k),
    };
    expect(openInvoice(storage)).toBeNull();
    rememberOpenInvoice(12, storage);
    expect(openInvoice(storage)).toBe(12);
    rememberOpenInvoice(null, storage);
    expect(openInvoice(storage)).toBeNull();
    for (const bad of ["0", "-1", "1.5", "x", "99999999999999999"]) {
      m.set("ltr-pos-open-invoice", bad);
      expect(openInvoice(storage), bad).toBeNull();
    }
    // Storage that throws (disabled): nothing remembered, nothing thrown.
    const throwing = { getItem: () => { throw new Error("denied"); }, setItem: () => { throw new Error("denied"); }, removeItem: () => undefined };
    expect(() => rememberOpenInvoice(3, throwing)).not.toThrow();
    expect(openInvoice(throwing)).toBeNull();
  });

  it("says why the server cannot be reached in plain words, without the SDK's prefix", () => {
    const down = new HttpError(502, "session: HTTP 502: the wallet service could not be reached", '{"error":"the wallet service could not be reached"}');
    expect(unreachable(down, en)).toBe("The wallet service could not be reached.");
    expect(unreachable(new HttpError(500, "session: HTTP 500", "<html>"), en)).toBe("The point-of-sale server answered with an error (HTTP 500).");
    expect(unreachable(new TransportError("/api/session", "cannot reach /api/session", { timedOut: false }), en)).toBe("The point-of-sale server did not answer.");
    expect(unreachable(new TransportError("/api/session", "no answer", { timedOut: true }), en)).toBe("The point-of-sale server did not answer in time.");
    for (const e of [down, new Error("session: the answer has no CSRF token or network")]) expect(unreachable(e, en)).not.toMatch(/session:|HTTP 502/);
  });

  it("says the server's reasons in the language of the page", () => {
    const wait = new HttpError(429, "session: HTTP 429", '{"error":"too many wrong access tokens from this address: try again in 30 seconds"}');
    expect(unreachable(wait, en)).toMatch(/^Too many wrong access tokens from this address\. Try again in 30 sec/);
    expect(unreachable(wait, textsFor("de"))).toMatch(/Versuchen Sie es in 30 Sek/);
    const down = new HttpError(502, "x", '{"error":"the wallet service could not be reached"}');
    expect(unreachable(down, textsFor("ar"))).toBe("تعذّر الوصول إلى خدمة المحفظة.");
    const odd = new HttpError(502, "x", '{"error":"something nobody planned for"}');
    expect(unreachable(odd, textsFor("ja"))).toContain("something nobody planned for");
    expect(describeError(new Error("amount below the dust limit"), en)).toBe("Something went wrong. Technical detail: amount below the dust limit");
  });
});
