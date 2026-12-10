import { describe, expect, it } from "vitest";
import { qrModules } from "./qr";
import { formatUri } from "./uri";

const RLT = "rlt1pqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0jqlxkzgs";

describe("QR codes", () => {
  it("draws a payment link", () => {
    const qr = qrModules(formatUri({ address: RLT, amount: "1.5", label: "Rent" }));
    expect(qr?.size).toBeGreaterThan(20);
    expect(qr?.path).toMatch(/^M\d+ \d+h1v1h-1z/);
  });

  it("gives null, not an error, for a valid link too long for a QR code", () => {
    // Review finding: uqr throws "Data too long" and nothing caught it, so the page went blank.
    // A 256-character CJK label is within the text limits and the link within 4,096 bytes.
    const uri = formatUri({ address: RLT, amount: "1", label: "付".repeat(256) });
    expect(() => qrModules(uri)).not.toThrow();
    expect(qrModules(uri)).toBeNull();
    const accented = formatUri({ address: RLT, amount: "1", label: "é".repeat(256), message: "é".repeat(256) });
    expect(qrModules(accented)).toBeNull();
  });
});
