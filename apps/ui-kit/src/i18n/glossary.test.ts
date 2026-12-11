import { describe, expect, it } from "vitest";
import { GLOSSARY, glossaryTerm } from "./glossary";
import { LOCALES } from "./locales";

describe("the glossary", () => {
  const terms = Object.entries(GLOSSARY);
  it("has the key terms", () => {
    expect(terms.length).toBeGreaterThanOrEqual(60);
    for (const t of ["wallet", "recovery_words", "password", "send", "receive", "amount", "fee", "confirmation", "pending", "address", "address_book", "balance", "testnet", "faucet", "test_coins", "mining", "node", "peer", "block", "transaction", "swap", "quote", "rate", "refund", "unlock", "lock", "backup", "restore", "invoice", "point_of_sale"]) {
      expect(GLOSSARY, t).toHaveProperty(t);
    }
  });
  it("is filled in every language", () => {
    for (const [term, row] of terms) for (const l of LOCALES) expect(row[l].trim(), `${term} ${l}`).not.toBe("");
  });
  it("never translates or names anything it should not", () => {
    for (const [term, row] of terms) for (const l of LOCALES) {
      expect(row[l], `${term} ${l}`).not.toMatch(/Lataris|LTR|bitcoin|ethereum|bitcoin|usdc|usdt/i);
    }
  });
  it("writes the non-English terms in their own script", () => {
    expect(glossaryTerm("wallet", "ar")).toMatch(/\p{Script=Arabic}/u);
    expect(glossaryTerm("fee", "ru")).toMatch(/\p{Script=Cyrillic}/u);
    expect(glossaryTerm("fee", "ja")).toMatch(/\p{Script=Han}|\p{Script=Katakana}/u);
  });
  it("uses one word for one term inside a language, except where the languages agree on a loan word", () => {
    for (const l of LOCALES) {
      const seen = new Map<string, string>();
      for (const [term, row] of terms) {
        const w = row[l].toLowerCase();
        const other = seen.get(w);
        // A word standing for two terms is a defect unless it is the loan word both share (document it here).
        const allowed = new Set(["pos|point_of_sale", "faucet", "node", "peer", "block", "backup", "wallet", "password", "offline", "status", "error", "total", "mining", "swap", "block explorer", "coin"]);
        const sameFamily = (a: string, b: string) => [a, b].sort().join("|") === "confirm|confirmation";
        if (other && !allowed.has(w) && !sameFamily(other, term)) expect.soft(`${l}: "${w}" is both ${other} and ${term}`).toBe("unique");
        seen.set(w, term);
      }
    }
  });
});
