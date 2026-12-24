import { readFileSync } from "node:fs";
import { checkCatalogues, LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { CATALOGUES } from "./index";
import { textsFor } from "./text";

describe("the pay page's catalogues", () => {
  it("are complete in all thirteen languages: keys, placeholders, brand names", () => {
    expect(checkCatalogues(CATALOGUES, { allowSame: ["net.regtest", "shell.app", "state.title", "pay.reference"] })).toEqual([]);
  });

  it("has the no-JavaScript line of index.html in the catalogue's words", () => {
    const html = readFileSync(new URL("../../index.html", import.meta.url), "utf8");
    for (const l of LOCALES) expect(html, l).toContain(`<p lang="${l}" dir="${LOCALE_INFO[l].dir}">${CATALOGUES[l]?.["shell.noscript"]}</p>`);
  });

  it("keeps the safety-critical sentences: paid, expired, underpaid, and payments going to the shop", () => {
    for (const l of LOCALES) {
      const c = CATALOGUES[l] ?? {};
      expect(c["state.underpaid_sums"], l).toContain("{missing}");
      expect(c["state.underpaid_sums"], l).toContain("{received}");
      expect(c["state.overpaid"], l).toContain("{amount}");
      expect(c["shell.footer"], l).toContain("Lataris");
      expect(c["state.expired"]?.length, l).toBeGreaterThan(10);
      // Not one sentence for two things: waiting, lost, unknown and expired each say their own.
      const own = ["state.waiting", "state.mempool", "state.confirmed", "state.expired", "state.unknown", "state.dropped", "state.dropped_check", "state.late", "state.confirmed_late", "err.retry", "pay.stale"].map((k) => c[k]);
      expect(own.every(Boolean), l).toBe(true);
      expect(new Set(own).size, l).toBe(own.length);
    }
  });

  it("says no price, fiat or other coin anywhere", () => {
    for (const l of LOCALES) {
      for (const [k, v] of Object.entries(CATALOGUES[l] ?? {})) {
        expect(v, `${l} ${k}`).not.toMatch(/\$|€|£|USD|EUR|Bitcoin|Ethereum|BTC|ETH|USDC/);
      }
    }
  });

  it("writes the network in the language, and an amount with Latin digits and the ticker untouched", () => {
    expect(textsFor("de").network("devnet")).toBe("dem Testnetz");
    expect(textsFor("en").network("regtest")).toBe("regtest");
    for (const l of LOCALES) {
      const text = textsFor(l).ltr(150_000_000n);
      expect(text, l).toMatch(/^1[.,]5\u00a0LTR$/);
    }
    expect(textsFor("ar").iso("1.5 LTR")).toBe("⁦1.5 LTR⁩");
  });
});
