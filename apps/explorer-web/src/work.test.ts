import { workExponent } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { hashesPerBlock, targetFromBits } from "./work";

describe("work from bits", () => {
  it("decodes compact targets", () => {
    expect(targetFromBits("1d00ffff")).toBe(0xffffn << 208n);
    expect(targetFromBits("207fffff")).toBe(0x7fffffn << 232n);
    expect(targetFromBits("03123456")).toBe(0x123456n);
    expect(targetFromBits("02123456")).toBe(0x1234n);
    expect(targetFromBits("01800000")).toBeNull(); // negative
    expect(targetFromBits("1d000000")).toBeNull(); // zero
    expect(targetFromBits("nonsense")).toBeNull();
  });

  it("counts the expected hashes per block, exactly", () => {
    // A compact target of 1d00ffff: about 2^32 hashes per block.
    expect(hashesPerBlock("1d00ffff")).toBe(4295032833n);
    expect(workExponent(hashesPerBlock("1d00ffff") ?? 0n)).toBe(32);
    // Regtest's easiest target: two hashes.
    expect(hashesPerBlock("207fffff")).toBe(2n);
    // Mainnet's limit (0x1e00ffff): about 2^24.
    expect(workExponent(hashesPerBlock("1e00ffff") ?? 0n)).toBe(24);
    expect(hashesPerBlock("x")).toBeNull();
  });
});
