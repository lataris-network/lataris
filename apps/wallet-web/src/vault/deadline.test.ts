import { describe, expect, it } from "vitest";
import { Deadlines, HIDDEN_CLOSE_MS, HIDDEN_LOCK_MS } from "./deadline";

const at = (wall: number, mono = wall) => ({ wall, mono });
const MIN = 60_000;

describe("the vault's deadlines", () => {
  it("lock signing after five idle minutes, not before", () => {
    const d = new Deadlines(at(0));
    expect(d.due(at(5 * MIN - 1))).toBe("none");
    expect(d.due(at(5 * MIN))).toBe("lock");
    d.touch(at(5 * MIN));
    expect(d.due(at(6 * MIN))).toBe("none");
  });

  it("lock after 60 s hidden and close after 15 min hidden", () => {
    const d = new Deadlines(at(0), 60 * MIN);
    d.hidden(at(1000));
    expect(d.due(at(1000 + HIDDEN_LOCK_MS - 1))).toBe("none");
    expect(d.due(at(1000 + HIDDEN_LOCK_MS))).toBe("lock");
    expect(d.due(at(1000 + HIDDEN_CLOSE_MS))).toBe("close");
    d.hidden(at(10 * MIN));
    expect(d.due(at(1000 + HIDDEN_CLOSE_MS))).toBe("close");
  });

  it("are not extended by a wall clock set back or a monotonic clock that stopped", () => {
    const d = new Deadlines(at(100 * MIN, 0));
    // The wall clock jumps back an hour; the monotonic clock still says six minutes.
    expect(d.due({ wall: 40 * MIN, mono: 6 * MIN })).toBe("lock");
    // The machine slept: the monotonic clock barely moved, the wall clock did.
    expect(d.due({ wall: 106 * MIN, mono: 1000 })).toBe("lock");
  });

  it("keep the idle time between one and sixty minutes", () => {
    expect(new Deadlines(at(0), 0).idle).toBe(MIN);
    expect(new Deadlines(at(0), 600 * MIN).idle).toBe(60 * MIN);
    const d = new Deadlines(at(0));
    expect(d.signingLeftSecs(at(MIN))).toBe(240);
    d.hidden(at(MIN));
    expect(d.signingLeftSecs(at(MIN + 30_000))).toBe(30);
  });

  it("run faster only when told (the end-to-end tests' regtest clock)", () => {
    const d = new Deadlines(at(0));
    d.setScale(60);
    expect(d.due(at(5_000))).toBe("lock");
    d.setScale(Number.NaN);
    expect(d.due(at(5_000))).toBe("none");
  });
});
