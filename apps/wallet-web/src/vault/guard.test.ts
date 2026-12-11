import { describe, expect, it } from "vitest";
import { beforeTry, CLEAR, type Guard, waitAfter } from "./guard";

describe("wrong-password backoff", () => {
  it("follows walletd's schedule: three free tries, then 1 s doubling to 60 s", () => {
    expect([0, 1, 2, 3, 4, 5, 6, 8, 9, 20].map(waitAfter)).toEqual([0, 0, 0, 1, 2, 4, 8, 32, 60, 60]);
  });

  it("counts a try as wrong before the key derivation, and refuses one during a wait", () => {
    let g: Guard = CLEAR;
    const now = 1_000_000;
    for (let i = 0; i < 3; i++) {
      const b = beforeTry(g, now);
      expect(b.refused).toBe(false);
      if (!b.refused) g = b.pessimistic;
    }
    expect(g).toEqual({ failures: 3, waitUntil: now + 1000 });
    const refused = beforeTry(g, now + 200);
    expect(refused).toEqual({ refused: true, waitSecs: 1 });
    const next = beforeTry(g, now + 1000);
    expect(next).toEqual({ refused: false, pessimistic: { failures: 4, waitUntil: now + 1000 + 2000 } });
  });
});
