import { describe, expect, it } from "vitest";
import { type AddressCheck, checkFor, reusableCheck } from "./addresscheck";

const A = "lt1qexampleaddressaaaa";
const B = "lt1qexampleaddressbbbb";
const valid = (address: string, label?: string): AddressCheck => ({
  for: address,
  result: { valid: true, address, ...(label ? { label } : {}) },
});

describe("Send's address check", () => {
  it("holds only for the text it was made for (trimmed)", () => {
    expect(checkFor(null, A)).toBeNull();
    expect(checkFor(valid(A), `  ${A} `)).toEqual({ valid: true, address: A });
    expect(checkFor(valid(A), B)).toBeNull();
    // A check of a prefix typed on the way does not hold for the whole address.
    expect(checkFor(valid(A.slice(0, 10)), A)).toBeNull();
  });

  it("on submit: reused only for the address in the field now; otherwise the wallet is asked again", () => {
    // Typed A, checked; then B typed fast and submitted before B's check: A's answer is not used.
    expect(reusableCheck(valid(A, "Bob"), B)).toBeNull();
    expect(reusableCheck(valid(A, "Bob"), A)).toEqual({ valid: true, address: A, label: "Bob" });
    // An invalid answer is never built from.
    expect(reusableCheck({ for: A, result: { valid: false, error: "bad checksum" } }, A)).toBeNull();
  });

  it("an answer that arrives late for an earlier text does not hold for the text now", () => {
    // The field went A -> B; A's answer comes in after B's (out of order) and is kept as the last one.
    const late: AddressCheck = valid(A, "Bob");
    expect(checkFor(late, B)).toBeNull();
    expect(reusableCheck(late, B)).toBeNull();
  });
});
