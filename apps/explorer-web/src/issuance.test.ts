import { describe, expect, it } from "vitest";
import { issuanceEras, issuedBy } from "./issuance";

// Regtest's schedule: 50 coins, halving every 210 000 blocks, no launch period; [SUBSIDY-1]'s total, which
// leaves out the genesis block (the e2e test checks the API gives this figure).
const regtest = { initial_subsidy: 50e8, halving_interval: 210_000, launch_free_blocks: 0, most_ever: 2_099_994_997_690_000 };

describe("issuanceEras", () => {
  it("adds up to [SUBSIDY-1]'s total, era by era", () => {
    const eras = issuanceEras(regtest);
    expect(eras).not.toBeNull();
    expect(eras?.length).toBe(33);
    expect(eras?.[0]).toMatchObject({ from: 0, to: 209_999, subsidy: 50e8, paying: 209_999 });
    expect(eras?.[1]).toMatchObject({ from: 210_000, subsidy: 25e8, paying: 210_000 });
    expect(eras?.at(-1)?.issuedAtEnd).toBe(regtest.most_ever);
  });

  it("refuses a schedule that does not reach the API's total", () => {
    expect(issuanceEras({ ...regtest, most_ever: regtest.most_ever + 1 })).toBeNull();
    expect(issuanceEras({ ...regtest, halving_interval: 0 })).toBeNull();
  });

  it("leaves out a launch period, which pays nothing", () => {
    const s = { initial_subsidy: 8, halving_interval: 10, launch_free_blocks: 3, most_ever: 0 };
    // Era 0 pays blocks 4–9 (6 × 8), era 1 10 × 4, era 2 10 × 2, era 3 10 × 1.
    s.most_ever = 48 + 40 + 20 + 10;
    const eras = issuanceEras(s);
    expect(eras?.map((e) => e.paying)).toEqual([6, 10, 10, 10]);
    expect(eras && issuedBy(eras, 3, 3)).toBe(0);
    expect(eras && issuedBy(eras, 3, 12)).toBe(48 + 3 * 4);
  });

  it("issued by a height matches the API's 50 coins a block on regtest", () => {
    const eras = issuanceEras(regtest);
    expect(eras && issuedBy(eras, 0, 160)).toBe(160 * 50e8);
  });
});
