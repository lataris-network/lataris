import { formatNumber, NBSP } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { formatSpan, layoutStrip, MAX_SIDE, MIN_SIDE, median, side, type StripBlock, summarise } from "./strip";

const block = (height: number, time: number, weight = 1000, tx_count = 1): StripBlock => ({
  height,
  hash: `h${height}`,
  time,
  weight,
  tx_count,
});

describe("the block strip", () => {
  it("sizes squares by area, the heaviest at the largest", () => {
    expect(side(400, 400)).toBe(MAX_SIDE);
    expect(side(100, 400)).toBe(MAX_SIDE / 2);
    expect(side(1, 1_000_000)).toBe(MIN_SIDE);
    expect(side(5, 0)).toBe(MIN_SIDE);
  });

  it("places blocks by time, the tip at the right, oldest at the left", () => {
    const blocks = [block(3, 1200), block(1, 0), block(2, 600)];
    const { marks, ticks } = layoutStrip(blocks, 400, 120);
    expect(marks.map((m) => m.block.height)).toEqual([1, 2, 3]);
    const [a, b, c] = marks.map((m) => m.x) as [number, number, number];
    expect(a).toBeLessThan(b);
    // Columns are one largest square wide, so evenly spaced blocks land within a column of even.
    expect(Math.abs(b - a - (c - b))).toBeLessThanOrEqual(MAX_SIDE + 2);
    expect(c).toBeGreaterThan(400 - 2 * (MAX_SIDE + 2));
    expect(marks[0]?.interval).toBeNull();
    expect(marks[2]?.interval).toBe(600);
    expect(ticks[0]?.label).toBe("tip");
    expect(ticks.at(-1)?.label).toBe(`−20${NBSP}min`);
  });

  it("stacks a burst instead of drawing it on top of itself, and keeps it inside the box", () => {
    const burst = Array.from({ length: 30 }, (_, i) => block(i + 1, 1000));
    const { marks } = layoutStrip(burst, 300, 60);
    const spots = new Set(marks.map((m) => `${m.x},${m.y}`));
    expect(spots.size).toBe(30);
    for (const m of marks) {
      expect(m.y - m.size / 2).toBeGreaterThanOrEqual(0);
      expect(m.y + m.size / 2).toBeLessThanOrEqual(60);
    }
  });

  it("marks a long wait when it stands out", () => {
    const times = [0, 60, 120, 180, 240, 1500, 1560];
    const { gap } = layoutStrip(
      times.map((t, i) => block(i, t)),
      800,
      120,
    );
    expect(gap?.seconds).toBe(1260);
    expect(gap?.height).toBe(5);
    const even = layoutStrip(
      [0, 60, 120, 180].map((t, i) => block(i, t)),
      800,
      120,
    );
    expect(even.gap).toBeNull();
  });

  it("draws open squares for blocks with only the coinbase", () => {
    const { marks } = layoutStrip([block(1, 0, 900, 1), block(2, 60, 9000, 4)], 200, 60);
    expect(marks.map((m) => m.empty)).toEqual([true, false]);
  });

  it("says what it shows", () => {
    const text = summarise([block(10, 0), block(11, 60, 5000, 3), block(12, 61), block(13, 361)], 60);
    expect(text).toContain("The last 4 blocks, 10 to 13, span");
    expect(text).toContain(`one every 120.3${NBSP}s on average (median 60.0${NBSP}s), against a target of 60${NBSP}s.`);
    expect(text).toContain(`The longest wait was 5${NBSP}min, before block 13.`);
    expect(text).toContain("1 block came within a second of the one before.");
    expect(text).toContain(`The heaviest, block 11, weighs ${formatNumber(5000)}${NBSP}WU.`);
    expect(summarise([])).toBe("No blocks yet.");
  });

  it("writes spans of time", () => {
    expect(formatSpan(45)).toBe(`45${NBSP}s`);
    expect(formatSpan(230)).toBe(`3${NBSP}min 50${NBSP}s`);
    expect(formatSpan(7500)).toBe(`2${NBSP}h 5${NBSP}min`);
    expect(median([5, 1, 3])).toBe(3);
    expect(median([4, 1, 3, 2])).toBe(2.5);
  });
});
