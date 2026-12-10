import { describe, expect, it } from "vitest";
import type { Coin } from "./api";
import { isSavingsCoin, spendableUnits } from "./spendable";

const coin = (outpoint: string, amount_units: number, kind = "p2pqh"): Coin => ({
  txid: outpoint.split(":")[0] ?? "",
  vout: 0,
  outpoint,
  address: null,
  label: null,
  height: 101,
  confirmations: 10,
  coinbase: false,
  spendable: true,
  frozen: false,
  kind,
  amount: "",
  amount_units,
});

const savings = coin("s:0", 50_000_000, "hybrid");
const ordinary = coin("o:0", 20_000_000);
const coins = [savings, ordinary, coin("o:1", 5_000_000)];

describe("what a payment can spend", () => {
  it("tells savings coins from ordinary ones", () => {
    expect(isSavingsCoin(savings)).toBe(true);
    expect(isSavingsCoin(coin("p:0", 1, "p2slh"))).toBe(true);
    expect(isSavingsCoin(ordinary)).toBe(false);
    expect(isSavingsCoin({})).toBe(false);
  });

  it("is the ordinary balance when no coin is chosen", () => {
    expect(spendableUnits(25_000_000, coins, [], false)).toBe(25_000_000);
  });

  it("counts a chosen savings coin, even with an ordinary balance of 0", () => {
    // Every ordinary coin migrated to savings: the Savings page says to spend one by choosing it.
    expect(spendableUnits(0, [savings], [savings.outpoint], false)).toBe(50_000_000);
    expect(spendableUnits(0, [savings], [savings.outpoint], true)).toBe(50_000_000);
  });

  it("is what the chosen coins hold when nothing is added", () => {
    expect(spendableUnits(25_000_000, coins, ["o:1"], false)).toBe(5_000_000);
    expect(spendableUnits(25_000_000, coins, ["s:0", "o:1"], false)).toBe(55_000_000);
  });

  it("adds the ordinary balance once when other coins may be added", () => {
    expect(spendableUnits(25_000_000, coins, ["s:0"], true)).toBe(75_000_000);
    expect(spendableUnits(25_000_000, coins, ["s:0", "o:0"], true)).toBe(75_000_000);
  });

  it("does not guess while the coins are loading", () => {
    expect(spendableUnits(25_000_000, undefined, ["s:0"], false)).toBeNull();
    expect(spendableUnits(25_000_000, undefined, [], false)).toBe(25_000_000);
  });
});
