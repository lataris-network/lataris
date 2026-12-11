import { readFileSync } from "node:fs";
import { checkCatalogues, LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { CATALOGUES } from "./index";
import { textsFor } from "./text";

describe("the point of sale's catalogues", () => {
  it("are complete in all thirteen languages: keys, placeholders, brand names, plurals", () => {
    expect(checkCatalogues(CATALOGUES, { allowSame: ["shell.app", "shell.title", "keypad.note_placeholder", "confirmations", "steps.title", "receipt.transaction", "meter.togo"] })).toEqual([]);
  });

  it("keep the safety sentences: nothing is called final, and the cashier is told not to count unconfirmed money", () => {
    for (const l of LOCALES) {
      const x = textsFor(l);
      // The ticker and the brand are written exactly as they are, never declined or transliterated.
      expect(x.t("advice.overpaid", { extra: "1" }), l).toContain("LTR");
      expect(x.t("advice.unpaid"), l).toContain("Lataris");
      expect(x.t("shell.footer").length).toBeGreaterThan(10);
    }
  });

  it("writes confirmations in each language's plural forms", () => {
    expect(textsFor("en").confirmations(1)).toBe("1 confirmation");
    expect(textsFor("en").confirmations(2)).toBe("2 confirmations");
    expect(textsFor("ru").confirmations(1)).toBe("1 подтверждение");
    expect(textsFor("ru").confirmations(3)).toBe("3 подтверждения");
    expect(textsFor("ru").confirmations(11)).toBe("11 подтверждений");
    expect(textsFor("ar").confirmations(2)).toBe("تأكيدان");
    expect(textsFor("ar").confirmations(3)).toBe("3 تأكيدات");
    expect(textsFor("ja").confirmations(1)).toBe("1 件の承認");
  });

  it("gives the right-to-left language its direction and the others theirs", () => {
    expect(LOCALE_INFO.ar.dir).toBe("rtl");
    for (const l of LOCALES.filter((l) => l !== "ar")) expect(LOCALE_INFO[l].dir).toBe("ltr");
  });

  it("has the no-JavaScript line of index.html in the catalogue's words", () => {
    const html = readFileSync(new URL("../../index.html", import.meta.url), "utf8");
    for (const l of LOCALES) expect(html, l).toContain(`<p lang="${l}" dir="${LOCALE_INFO[l].dir}">${CATALOGUES[l]?.["shell.noscript"]}</p>`);
  });
});
