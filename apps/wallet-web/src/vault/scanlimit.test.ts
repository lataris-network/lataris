import { describe, expect, it } from "vitest";
import { MAX_SCAN_WAIT_MS, ROUND_LIMIT_MS, SCAN_LIMIT_MS, ScanClock, roundEnds } from "./scanlimit";

describe("a restore's scan time (review C, L3)", () => {
  it("never waits longer than its cap, whatever Retry-After says", () => {
    const c = new ScanClock(0);
    expect(c.wait(600, 0, 3_000)).toBe(MAX_SCAN_WAIT_MS);
    expect(c.wait(2, 0, 3_000)).toBe(2_000);
    expect(c.wait(undefined, 0, 3_000)).toBe(3_000);
  });

  it("ends a hostile service's endless refusals within the limit", () => {
    const c = new ScanClock(1_000);
    let now = 1_000;
    let waits = 0;
    for (;;) {
      const w = c.wait(600, now, 3_000);
      if (w === null) break;
      now += w;
      waits += 1;
      expect(waits).toBeLessThan(10_000);
    }
    expect(now - 1_000).toBeLessThanOrEqual(SCAN_LIMIT_MS);
    expect(c.expired(1_000 + SCAN_LIMIT_MS)).toBe(true);
    expect(c.expired(1_000 + SCAN_LIMIT_MS - 1)).toBe(false);
  });

  it("is minutes, not hours", () => {
    expect(SCAN_LIMIT_MS).toBeLessThanOrEqual(30 * 60_000);
    expect(MAX_SCAN_WAIT_MS).toBeLessThanOrEqual(60_000);
  });
});

describe("a round of the background sync", () => {
  it("ends after its time, however many answers the service still announces", () => {
    let now = 5_000;
    let answers = 0;
    while (roundEnds(5_000, now, false) === null) {
      now += 50;
      answers += 1;
      expect(answers).toBeLessThan(1_000_000);
    }
    expect(now - 5_000).toBe(ROUND_LIMIT_MS);
    expect(roundEnds(5_000, now, false)).toBe("late");
    expect(ROUND_LIMIT_MS).toBeLessThanOrEqual(SCAN_LIMIT_MS);
  });

  it("makes way at once for a restore's scan that waits for it", () => {
    expect(roundEnds(5_000, 5_000, false)).toBeNull();
    expect(roundEnds(5_000, 5_000, true)).toBe("yields");
    // Which is no failure, however long it took.
    expect(roundEnds(5_000, 5_000 + 2 * ROUND_LIMIT_MS, true)).toBe("yields");
  });
});
