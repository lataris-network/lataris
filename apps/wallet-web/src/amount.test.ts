import { describe, expect, it } from "vitest";
import { MAX_MONEY, parseCoins, unitsToCoins } from "./amount";

describe("parseCoins", () => {
  it("parses exactly", () => {
    expect(parseCoins("1.5")).toEqual({ ok: true, units: 150_000_000n, text: "1.5" });
    expect(parseCoins(" 0.00000001 ")).toMatchObject({ ok: true, units: 1n });
    expect(parseCoins(".5")).toMatchObject({ ok: true, units: 50_000_000n });
    expect(parseCoins("12.")).toMatchObject({ ok: true, units: 1_200_000_000n, text: "12" });
    expect(parseCoins("21000000")).toMatchObject({ ok: true, units: MAX_MONEY });
    // No float rounding: 0.1 + 0.2 style inputs are exact.
    expect(parseCoins("0.30000000")).toMatchObject({ ok: true, units: 30_000_000n, text: "0.3" });
  });

  it("refuses what is not an amount", () => {
    for (const bad of ["", "0", "0.000000001", "-1", "1e3", "1,5", "1.2.3", "abc", "21000000.00000001", "+1"]) {
      expect(parseCoins(bad).ok, bad).toBe(false);
    }
  });

  it("formats units", () => {
    expect(unitsToCoins(1n)).toBe("0.00000001");
    expect(unitsToCoins(250_000_000n)).toBe("2.5");
    expect(unitsToCoins(MAX_MONEY)).toBe("21000000");
  });
});
