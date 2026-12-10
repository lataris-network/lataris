import { describe, expect, it } from "vitest";
import { isUneconomic, spendCost } from "./dust";

describe("dust warning", () => {
  it("is exact at the boundary", () => {
    expect(isUneconomic(1_332n, 1_333)).toBe(true);
    expect(isUneconomic(1_333n, 1_333)).toBe(false);
    expect(isUneconomic(1_334n, 1_333)).toBe(false);
    expect(isUneconomic(0n, 0)).toBe(false);
  });

  it("prices the spend like the wallet: the vsize rounded up, times the rate", () => {
    expect(spendCost(5_329, 1)).toBe(1_333);
    expect(spendCost(5_328, 1)).toBe(1_332);
    expect(spendCost(5_329, 10)).toBe(13_330);
  });
});
