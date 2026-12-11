import { readFileSync } from "node:fs";
import { checkCatalogues, LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { checkAddress } from "../address";
import { refusal } from "../App";
import { ApiError, formatWait } from "../api";
import { CATALOGUES } from "./index";
import { textsFor } from "./text";

describe("the faucet's catalogues", () => {
  it("are complete in all thirteen languages: keys, placeholders, brand names, plurals", () => {
    expect(checkCatalogues(CATALOGUES, { allowSame: ["shell.app", "wait.s", "wait.min", "wait.h", "wait.h_min", "net.regtest", "pow.meter_end", "announce.status", "claim.row_tx", "hashes", "pow.label", "shell.title"] })).toEqual([]);
  });

  it("has the no-JavaScript line of index.html in the catalogue's words", () => {
    const html = readFileSync(new URL("../../index.html", import.meta.url), "utf8");
    for (const l of LOCALES) expect(html, l).toContain(`<p lang="${l}" dir="${LOCALE_INFO[l].dir}">${CATALOGUES[l]?.["shell.noscript"]}</p>`);
  });

  it("writes the faucet's refusals and the address checks in every language, with the brand untouched", () => {
    const main = "lt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnalds3wp42n";
    for (const l of LOCALES) {
      const x = textsFor(l);
      const r = checkAddress(main, "devnet", x);
      expect(r.ok, l).toBe(false);
      // The prefix of the right network is in the sentence, and no raw key is shown.
      expect(!r.ok && r.error, l).toContain("tlt1");
      expect(!r.ok && r.error, l).not.toMatch(/^addr\./);
      for (const reason of ["limit_address", "limit_network", "limit_share", "limit_budget", "rate", "stamp_raised", "busy", "cross_site", "network"]) {
        const m = refusal(new ApiError("x", 429, reason, 90), x);
        expect(m.title, `${l} ${reason}`).not.toMatch(/^refusal\./);
        expect(m.title.length, `${l} ${reason}`).toBeGreaterThan(3);
      }
      expect(checkAddress("", "devnet", x).ok).toBe(false);
    }
  });

  it("writes waits and hash counts in each language's units and plurals", () => {
    expect(formatWait(5400)).toBe("1 h 30 min");
    expect(textsFor("en").hashes(1)).toBe("1 hash");
    expect(textsFor("en").hashes(2)).toBe("2 hashes");
    expect(textsFor("ru").hashes(3)).toContain("хеш");
    expect(textsFor("ja").hashes(3)).toContain("3");
    expect(textsFor("de").hashrate(18_600_000)).toBe("18,6 MH/s");
    expect(textsFor("en").hashrate(11)).toBe("11.0 H/s");
    expect(textsFor("en").hashrate(204e12)).toBe("204 TH/s");
  });

  it("keeps an address left to right inside a right-to-left sentence", () => {
    const x = textsFor("ar");
    expect(x.iso("tlt1")).toBe("⁦tlt1⁩");
    expect(textsFor("en").iso("tlt1")).toBe("tlt1");
    expect(LOCALE_INFO.ar.dir).toBe("rtl");
  });
});
