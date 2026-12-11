import { describe, expect, it } from "vitest";
import { addressKey, duplicateOf, outputsOf, totalUnits } from "./recipients";

const row = (id: number, address: string, amount: string) => ({ id, address, amount });

describe("recipients of one payment", () => {
  it("names the earlier row of a repeated address, in any case and with spaces", () => {
    const rows = [row(1, "rlt1abc", "1"), row(2, "rlt1def", "2"), row(3, " RLT1ABC ", "3"), row(4, "", "4"), row(5, "", "5")];
    expect(duplicateOf(rows)).toEqual([null, null, 1, null, null]);
    expect(addressKey(" RLT1ABC ")).toBe("rlt1abc");
  });
  it("gives the outputs in the order of the rows, with the amounts as the wallet writes them", () => {
    expect(outputsOf([row(1, " rlt1abc ", "1.50"), row(2, "rlt1def", "2")])).toEqual([
      { address: "rlt1abc", amount: "1.5" },
      { address: "rlt1def", amount: "2" },
    ]);
  });
  it("adds the amounts exactly, or says nothing while one is wrong", () => {
    expect(totalUnits([row(1, "", "0.1"), row(2, "", "0.2")])).toBe(30_000_000n);
    expect(totalUnits([row(1, "", "0.1"), row(2, "", "x")])).toBeNull();
    expect(totalUnits([row(1, "", "")])).toBeNull();
  });
});
