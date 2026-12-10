import { describe, expect, it } from "vitest";
import type { WalletInfo } from "./api";
import { MIN_GAP, parseGap, scanProgress, suggestedGap } from "./rescan";

type Loaded = Extract<WalletInfo, { loaded: true }>;

function info(over: Partial<Loaded>): Loaded {
  return {
    loaded: true,
    network: "regtest",
    kind: "hd",
    locked: false,
    unlocked_for: 300,
    synced_height: 500,
    birth_height: 0,
    txcount: 0,
    gap_exceeded: false,
    gap_window: 100,
    gap_window_set: null,
    gap_window_max: 5000,
    node_height: 500,
    sync_error: null,
    balances: {
      confirmed: "0",
      confirmed_units: 0,
      unconfirmed: "0",
      unconfirmed_units: 0,
      immature: "0",
      immature_units: 0,
      total: "0",
      total_units: 0,
    },
    ...over,
  };
}

describe("the window typed in", () => {
  it("is a whole number from the minimum to the wallet's maximum", () => {
    expect(parseGap(" 1000 ", 5000)).toEqual({ gap: 1000 });
    expect(parseGap(String(MIN_GAP), 5000)).toEqual({ gap: MIN_GAP });
    expect(parseGap("5000", 5000)).toEqual({ gap: 5000 });
    for (const bad of ["5001", "19", "0", "-5", "1e3", "12.5", "", "lots", "1,000"]) {
      expect(parseGap(bad, 5000), bad).toHaveProperty("error");
    }
  });

  it("is offered at 1,000, or twice the window already kept, within the maximum", () => {
    expect(suggestedGap({ gap_window: 100, gap_window_max: 5000 })).toBe(1000);
    expect(suggestedGap({ gap_window: 1600, gap_window_max: 5000 })).toBe(3200);
    expect(suggestedGap({ gap_window: 4000, gap_window_max: 5000 })).toBe(5000);
  });
});

describe("a rescan's progress", () => {
  const started = 1_000;

  it("waits for info fetched after the rescan began (older info still shows the old tip)", () => {
    expect(scanProgress(info({}), started, started)).toEqual({ state: "starting" });
    expect(scanProgress(info({}), started - 1, started)).toEqual({ state: "starting" });
  });

  it("counts blocks from the birth height, and is never 100% before the tip", () => {
    expect(scanProgress(info({ synced_height: null }), started + 1, started)).toEqual({
      state: "scanning",
      at: null,
      tip: 500,
      percent: 0,
    });
    expect(scanProgress(info({ birth_height: 100, synced_height: 299, node_height: 499 }), started + 1, started)).toEqual({
      state: "scanning",
      at: 299,
      tip: 499,
      percent: 50,
    });
    expect(scanProgress(info({ synced_height: 499 }), started + 1, started)).toMatchObject({ percent: 99 });
    expect(scanProgress(info({ node_height: null, synced_height: 10 }), started + 1, started)).toMatchObject({
      state: "scanning",
      percent: 0,
    });
  });

  it("is done at the node's tip, and asks for an unlock when the window could not be kept", () => {
    expect(scanProgress(info({}), started + 1, started)).toEqual({ state: "done", tip: 500 });
    expect(scanProgress(info({ gap_exceeded: true }), started + 1, started)).toEqual({ state: "needs_unlock" });
  });
});
