import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { hexToBytes, StampSearch, stampPrefix } from "./pow";

// The same vector as `stamp::tests::the_stamp_matches_the_web_apps_vector` in bins/ltr-faucet:
// the first nonce from 0 whose hash has enough leading zero bits.
const CHALLENGE = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728";
const ADDRESS = "tlt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnaldsshnjmu";

function hashOf(nonce: bigint): string {
  const n = Buffer.alloc(8);
  n.writeBigUInt64LE(nonce);
  return createHash("sha256")
    .update(Buffer.concat([hexToBytes(CHALLENGE), Buffer.from(ADDRESS), n]))
    .digest("hex");
}

describe("the stamp", () => {
  it("finds the same nonce as the faucet's Rust code", () => {
    const s12 = new StampSearch(CHALLENGE, ADDRESS, 12);
    expect(s12.step(1_000_000)).toBe("2378");
    expect(s12.tried).toBe(2379);
    expect(hashOf(2378n)).toBe("00038ae2fbf836ae86cca89e53728cbd837f858a8899135617c7912ef8a36b2c");
    const s16 = new StampSearch(CHALLENGE, ADDRESS.toUpperCase(), 16);
    expect(s16.step(1_000_000)).toBe("29784");
  });

  it("works in slices and reports nothing until it has found one", () => {
    const s = new StampSearch(CHALLENGE, ADDRESS, 12);
    expect(s.step(1000)).toBeNull();
    expect(s.step(1000)).toBeNull();
    expect(s.step(1000)).toBe("2378");
  });

  it("carries into the high word of the nonce", () => {
    const start = 0xffff_fff0;
    const s = new StampSearch(CHALLENGE, ADDRESS, 4, start);
    const nonce = BigInt(s.step(10_000) ?? "-1");
    expect(nonce >= BigInt(start)).toBe(true);
    expect(parseInt(hashOf(nonce).slice(0, 1), 16)).toBe(0);
  });

  it("hashes the address in lowercase after the challenge bytes", () => {
    const p = stampPrefix("ff00", "TLT1AB");
    expect([...p]).toEqual([0xff, 0x00, ...Buffer.from("tlt1ab")]);
    expect(() => hexToBytes("abc")).toThrow();
    expect(() => hexToBytes("zz")).toThrow();
  });
});
