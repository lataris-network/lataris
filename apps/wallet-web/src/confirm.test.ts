import { describe, expect, it } from "vitest";
import type { TxWork } from "./api";
import { CAVEAT, meter, workMeter, workSeconds } from "./confirm";

describe("the confirmation meter (ADR 0011)", () => {
  it("counts one-minute blocks on main: 1, 10 and 60", () => {
    expect(meter("main", 0)).toMatchObject({ stage: "seen", small: 1, everyday: 10, large: 60 });
    expect(meter("main", 1).stage).toBe("small");
    expect(meter("main", 9).stage).toBe("small");
    expect(meter("main", 10).stage).toBe("everyday");
    expect(meter("main", 59).stage).toBe("everyday");
    expect(meter("main", 60).stage).toBe("large");
  });

  it("keeps the same times on other block intervals", () => {
    expect(meter("devnet", 0)).toMatchObject({ small: 2, everyday: 20, large: 120 });
    expect(meter("regtest", 0)).toMatchObject({ small: 1, everyday: 1, large: 6 });
    expect(meter("regtest", 1).stage).toBe("everyday");
  });

  it("never calls a payment final (review finding R-02)", () => {
    expect(meter("main", 10_000).summary).not.toMatch(/final/i);
    expect(meter("main", 10_000).summary).toBe(
      "An hour or more of the network’s work is on top of this payment. That is the usual wait for large amounts.",
    );
    // The caveat promises no finality: each confirmation only makes a payment harder to reverse.
    expect(CAVEAT).toBe("Each confirmation makes a payment harder to reverse. On a young network, wait longer for large amounts.");
    expect(CAVEAT).not.toMatch(/\bfinal\b|guarantee|irreversible/i);
  });

  it("says how far the next step is, in confirmations and time", () => {
    expect(meter("main", 0).summary).toBe("Not yet in a block. Safe for small payments after 1 confirmation (about a minute).");
    expect(meter("main", 3).summary).toBe("Safe for small payments. Everyday amounts after 7 confirmations more, about 7 minutes.");
    expect(meter("main", 59).summary).toBe("Safe for everyday amounts. Large amounts after 1 confirmation more, about a minute.");
    expect(meter("devnet", 0).summary).toBe("Not yet in a block. Safe for small payments after 2 confirmations (about a minute).");
    expect(meter("devnet", 1).summary).toBe("In a block. Safe for small payments after 1 confirmation more, about 30 seconds.");
  });
});

describe("the meter by the work on top (ADR 0014)", () => {
  it("says how many minutes of the network's work are on top, never safe or final", () => {
    // The explorer's numbers for block 100 of its test chain: 1,800 s of work.
    expect(workMeter(1_800).summary).toBe(
      "About 30 minutes of the network’s work is on top of this payment.",
    );
    expect(workMeter(600).summary).toContain("About 10 minutes of the network’s work is on top");
    expect(workMeter(45).summary).toContain("About 45 seconds of the network’s work is on top");
    // Never "About 0 seconds" or "1 seconds" (regtest blocks come faster than the target).
    expect(workMeter(0).summary).toContain("Less than a second of the network’s work is on top");
    expect(workMeter(0.9).summary).toContain("Less than a second of the network’s work is on top");
    expect(workMeter(1).summary).toContain("About a second of the network’s work is on top");
    expect(workMeter(70).summary).toContain("About a minute of the network’s work is on top");
    expect(workMeter(7_200).summary).toContain("About 2 hours of the network’s work is on top");
    for (const s of [0, 59, 60, 599, 600, 3_599, 3_600, 1e9]) {
      const m = workMeter(s);
      expect(`${m.summary} ${m.waits}`).not.toMatch(/safe|final/i);
    }
  });

  it("reaches each step by work, not by the number of blocks", () => {
    expect(workMeter(59).stage).toBe("seen");
    expect(workMeter(60).stage).toBe("small");
    expect(workMeter(599).stage).toBe("small");
    expect(workMeter(600).stage).toBe("everyday");
    expect(workMeter(3_599).stage).toBe("everyday");
    expect(workMeter(3_600).stage).toBe("large");
    expect(workMeter(-5).seconds).toBe(0);
  });

  it("uses the figure only for a confirmed payment the node answered for", () => {
    const work = (over: Partial<TxWork>): TxWork => ({
      status: "confirmed",
      available: true,
      seconds_of_work: 1_800,
      rate: { blocks: 101, work: "202", seconds: 60_600, hashes_per_second: "0.003" },
      tip: { height: 102, hash: "00" },
      source: "node",
      estimate: true,
      note: "",
      ...over,
    });
    expect(workSeconds({ status: "confirmed", work: work({}) })).toBe(1_800);
    // The block-count fallback: no figure, the node did not answer, not in a block, or no rate.
    expect(workSeconds({ status: "confirmed", work: null })).toBeNull();
    expect(workSeconds({ status: "confirmed" })).toBeNull();
    expect(workSeconds({ status: "confirmed", work: work({ available: false }) })).toBeNull();
    expect(workSeconds({ status: "confirmed", work: work({ seconds_of_work: null }) })).toBeNull();
    expect(workSeconds({ status: "pending", work: work({ status: "pending", seconds_of_work: 0 }) })).toBeNull();
    expect(workSeconds({ status: "confirmed", work: work({ status: "pending" }) })).toBeNull();
  });
});
