import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { checkAddress } from "./address";

interface Vector {
  address: string;
  network: string;
  valid: boolean;
  comment: string;
}

// The consensus address vectors (SPEC [ADDR-1]), shared with the Rust and Python checks.
const vectors: Vector[] = JSON.parse(
  readFileSync(new URL("../../../testdata/consensus/rules.json", import.meta.url), "utf8"),
).addresses;

describe("checkAddress", () => {
  it("agrees with every consensus address vector", () => {
    expect(vectors.length).toBeGreaterThan(10);
    for (const v of vectors) {
      expect(checkAddress(v.address, v.network).ok, `${v.comment}: ${v.address}`).toBe(v.valid);
    }
  });

  it("returns the lowercase form and refuses mixed case", () => {
    const upper = "TLT1P35WHM2HYMH3Z099RJY864ADHRZ3HAFUJTZYDNUCEDNL9P4PNALDSSHNJMU";
    expect(checkAddress(` ${upper} `, "devnet")).toEqual({ ok: true, address: upper.toLowerCase() });
    const mixed = "tlt1P35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnaldsshnjmu";
    expect(checkAddress(mixed, "devnet")).toEqual({ ok: false, error: "The address mixes upper and lower case." });
  });

  it("says which network an address is for", () => {
    const main = "lt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnalds3wp42n";
    const r = checkAddress(main, "devnet");
    expect(r.ok).toBe(false);
    expect(!r.ok && r.error).toBe("This address is for the main network. This faucet pays addresses for testnet, which start with tlt1.");
    expect(checkAddress("", "devnet").ok).toBe(false);
    expect(checkAddress("tlt1bbbbbb", "devnet").ok).toBe(false);
    expect(checkAddress("tlt1qqqqqqqb", "devnet").ok).toBe(false);
  });
});
