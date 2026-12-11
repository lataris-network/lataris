import { describe, expect, it } from "vitest";
import { firstTime, lookalike, resembles, warningsFor } from "./lookalike";

const KNOWN = "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz";
// The same first four and last four characters of the body, another middle.
const FAKE = "rlt1pqurzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzd4f7fz";
const OTHER = "rlt1zqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0s9gs38f";

describe("look-alike addresses", () => {
  it("catches one that starts and ends like a known address", () => {
    expect(resembles(FAKE, KNOWN)).toBe(true);
    expect(lookalike(FAKE, [OTHER, KNOWN])).toBe(KNOWN);
  });
  it("is case-blind and ignores surrounding spaces, as the wallet does", () => {
    expect(lookalike(` ${FAKE.toUpperCase()} `, [KNOWN])).toBe(KNOWN);
  });
  it("never flags the known address itself, nor a different address", () => {
    expect(lookalike(KNOWN, [KNOWN])).toBeNull();
    expect(lookalike(KNOWN.toUpperCase(), [KNOWN])).toBeNull();
    expect(lookalike(OTHER, [KNOWN])).toBeNull();
    expect(lookalike(FAKE, [])).toBeNull();
  });
  it("needs both ends: one matching end is not enough", () => {
    const sameStart = `${KNOWN.slice(0, 10)}${"q".repeat(KNOWN.length - 20)}${"p".repeat(10)}`;
    const sameEnd = `${"q".repeat(10)}${"p".repeat(KNOWN.length - 20)}${KNOWN.slice(-10)}`;
    expect(resembles(sameStart, KNOWN)).toBe(false);
    expect(resembles(sameEnd, KNOWN)).toBe(false);
  });
  it("does not compare the network prefix, which every address of a network shares", () => {
    expect(resembles("lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz", KNOWN)).toBe(false);
  });
  it("copes with text that is too short to be an address", () => {
    expect(resembles("rlt1p", KNOWN)).toBe(false);
    expect(lookalike("", [KNOWN])).toBeNull();
  });
});

describe("first-time addresses", () => {
  it("is true for an address not known, false for a known one in any case", () => {
    expect(firstTime(OTHER, [KNOWN])).toBe(true);
    expect(firstTime(KNOWN, [KNOWN])).toBe(false);
    expect(firstTime(` ${KNOWN.toUpperCase()}`, [KNOWN])).toBe(false);
  });
  it("lists a warning for each output that has one", () => {
    const w = warningsFor([KNOWN, FAKE, OTHER], [KNOWN]);
    expect(w).toEqual([
      { address: FAKE, lookalikeOf: KNOWN, firstTime: true },
      { address: OTHER, lookalikeOf: null, firstTime: true },
    ]);
    expect(warningsFor([KNOWN], [KNOWN])).toEqual([]);
  });
});
