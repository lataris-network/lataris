import { describe, expect, it } from "vitest";
import { decodeChanges, encodeRows, fromHex, toHex } from "./rows";

describe("the rows buffer", () => {
  it("reads the core's changes: the file first, then writes and deletes", () => {
    const buf = new Uint8Array([1, 2, 0, 0, 0, 9, 8, 1, 0, 0, 0, 7, 1, 0, 0, 0, 6, 1, 0, 0, 0, 5, 0xff, 0xff, 0xff, 0xff]);
    const ch = decodeChanges(buf);
    expect(ch.ltw).toEqual(new Uint8Array([9, 8]));
    expect(ch.rows).toEqual([
      { key: new Uint8Array([7]), value: new Uint8Array([6]) },
      { key: new Uint8Array([5]), value: null },
    ]);
    expect(decodeChanges(new Uint8Array([0]))).toEqual({ ltw: null, rows: [] });
    expect(() => decodeChanges(new Uint8Array([1, 9, 0, 0, 0]))).toThrow();
  });

  it("writes a stored vault's rows and hex both ways", () => {
    const enc = encodeRows([{ key: new Uint8Array([1, 2]), value: new Uint8Array([3]) }]);
    expect([...enc]).toEqual([2, 0, 0, 0, 1, 2, 1, 0, 0, 0, 3]);
    expect(toHex(new Uint8Array([0, 255, 16]))).toBe("00ff10");
    expect(fromHex("00ff10")).toEqual(new Uint8Array([0, 255, 16]));
    expect(() => fromHex("0g")).toThrow();
  });
});
