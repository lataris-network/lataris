import { describe, expect, it } from "vitest";
import { confirmationMeter, meterSteps } from "./confirm.js";

describe("the meter's steps as a screen lists them", () => {
  it("keeps three steps where each needs its own number of confirmations (main: 1, 10, 60)", () => {
    expect(meterSteps(confirmationMeter("main", 0))).toEqual([
      { stages: ["small"], confirmations: 1 },
      { stages: ["everyday"], confirmations: 10 },
      { stages: ["large"], confirmations: 60 },
    ]);
  });

  it("merges steps that need the same confirmations, so no two lines read the same (regtest: 1, 1, 6)", () => {
    expect(meterSteps(confirmationMeter("regtest", 0))).toEqual([
      { stages: ["small", "everyday"], confirmations: 1 },
      { stages: ["large"], confirmations: 6 },
    ]);
  });

  it("merges all three when they are equal", () => {
    expect(meterSteps({ small: 2, everyday: 2, large: 2 })).toEqual([
      { stages: ["small", "everyday", "large"], confirmations: 2 },
    ]);
  });

  it("speaks of the network’s work with a typographic apostrophe", () => {
    expect(confirmationMeter("main", 60).summary).toBe(
      "An hour or more of the network’s work is on top of this payment. That is the usual wait for large amounts.",
    );
  });
});
