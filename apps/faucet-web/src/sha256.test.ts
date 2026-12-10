import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { leadingZeroBits, Midstate, sha256 } from "./sha256";

const hex = (b: Uint8Array) => Buffer.from(b).toString("hex");
const nodeSha = (b: Uint8Array) => createHash("sha256").update(b).digest("hex");

describe("sha256", () => {
  it("matches node's SHA-256 at every length around the block boundaries", () => {
    for (let n = 0; n < 200; n++) {
      const msg = Uint8Array.from({ length: n }, (_, i) => (i * 31 + n) & 0xff);
      expect(hex(sha256(msg)), `length ${n}`).toBe(nodeSha(msg));
    }
  });

  it("the midstate gives the hash of prefix and suffix", () => {
    for (const len of [0, 41, 55, 56, 63, 64, 104, 119, 120, 128]) {
      const prefix = Uint8Array.from({ length: len }, (_, i) => i & 0xff);
      const mid = new Midstate(prefix, 8);
      for (const k of [0, 1, 0xffffffff]) {
        const suffix = new Uint8Array(8);
        new DataView(suffix.buffer).setUint32(0, k, true);
        const words = mid.hash(suffix);
        const out = new Uint8Array(32);
        words.forEach((w, i) => new DataView(out.buffer).setUint32(4 * i, w));
        const whole = new Uint8Array(len + 8);
        whole.set(prefix);
        whole.set(suffix, len);
        expect(hex(out), `prefix ${len}, suffix ${k}`).toBe(nodeSha(whole));
      }
    }
  });

  it("counts leading zero bits across words", () => {
    expect(leadingZeroBits(Uint32Array.from([0, 0x00010000, 0, 0, 0, 0, 0, 0]))).toBe(47);
    expect(leadingZeroBits(new Uint32Array(8))).toBe(256);
    expect(leadingZeroBits(Uint32Array.from([0x80000000, 0, 0, 0, 0, 0, 0, 0]))).toBe(0);
  });
});
