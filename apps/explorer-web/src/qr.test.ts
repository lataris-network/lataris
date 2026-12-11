import { describe, expect, it } from "vitest";
import { qrModules } from "./qr";

describe("qrModules", () => {
  it("draws an address as a square of modules", () => {
    const qr = qrModules("lt1q" + "x".repeat(58));
    expect(qr).not.toBeNull();
    expect(qr?.size).toBeGreaterThan(20);
    expect(qr?.path.startsWith("M")).toBe(true);
  });
  it("is null for text that does not fit", () => {
    expect(qrModules("x".repeat(5000))).toBeNull();
  });
});
