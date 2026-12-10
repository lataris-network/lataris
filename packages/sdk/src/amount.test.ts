import { describe, expect, it } from "vitest";
import { DUST_LIMIT, formatLtr, formatLtrFixed, MAX_MONEY, parseLtr, toPositiveUnits, toUnits } from "./amount.js";
import { AmountError } from "./errors.js";
import { WAL8 } from "./test-util.js";

const reason = (f: () => unknown): string | undefined => {
  try {
    f();
  } catch (e) {
    if (e instanceof AmountError) return e.reason;
    throw e;
  }
  return undefined;
};

describe("exact amounts", () => {
  it("reads decimal LTR into units without floats", () => {
    expect(parseLtr("1")).toBe(100_000_000n);
    expect(parseLtr("0.1")).toBe(10_000_000n);
    expect(parseLtr("0.00000001")).toBe(1n);
    expect(parseLtr("12.34500000")).toBe(1_234_500_000n);
    expect(parseLtr("21000000")).toBe(MAX_MONEY);
    expect(parseLtr("0")).toBe(0n);
    // 0.1 + 0.2 in floating point is 0.30000000000000004; in units it is exact.
    expect(parseLtr("0.1") + parseLtr("0.2")).toBe(parseLtr("0.3"));
  });

  it("refuses what the services refuse, with a reason", () => {
    expect(reason(() => parseLtr("0.000000001"))).toBe("precision");
    expect(reason(() => parseLtr("21000000.00000001"))).toBe("range");
    for (const bad of ["", "-1", "+1", "1e3", "1.5e0", "1,5", ".5", "5.", " 1", "1 ", "0x10", "1000000000", "١"]) {
      expect(reason(() => parseLtr(bad)), bad).toBe("syntax");
    }
    expect(reason(() => parseLtr(1.5 as unknown as string))).toBe("type");
  });

  it("formats the shortest decimal, as the services and payment links write it", () => {
    for (const [u, text] of WAL8.coins_text) expect(formatLtr(BigInt(u))).toBe(text);
    expect(formatLtrFixed(150_000_000n)).toBe("1.50000000");
    expect(formatLtrFixed(0n)).toBe("0.00000000");
    expect(reason(() => formatLtr(-1n))).toBe("range");
    expect(reason(() => formatLtr(5 as unknown as bigint))).toBe("type");
  });

  it("takes bigint units or decimal strings, never numbers", () => {
    expect(toUnits("1.5")).toBe(150_000_000n);
    expect(toUnits(5n)).toBe(5n);
    expect(reason(() => toUnits(0.5 as unknown as bigint))).toBe("type");
    expect(reason(() => toUnits(MAX_MONEY + 1n))).toBe("range");
    expect(reason(() => toPositiveUnits("0"))).toBe("zero");
    expect(toPositiveUnits(DUST_LIMIT)).toBe(5_000n);
  });

  it("round-trips every amount it formats", () => {
    for (const u of [0n, 1n, 9n, 10n, 99_999_999n, 100_000_000n, 100_000_001n, MAX_MONEY - 1n, MAX_MONEY]) {
      expect(parseLtr(formatLtr(u))).toBe(u);
      expect(parseLtr(formatLtrFixed(u))).toBe(u);
    }
  });
});
