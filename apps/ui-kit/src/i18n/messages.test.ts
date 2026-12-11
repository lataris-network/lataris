import { describe, expect, it } from "vitest";
import { checkCatalogues } from "./completeness";
import { LOCALE_INFO, LOCALES } from "./locales";
import { amountErrorText, MESSAGES } from "./messages";

describe("the kit's own messages", () => {
  it("are complete in all thirteen languages", () => {
    expect(checkCatalogues(MESSAGES, { allowSame: ["net.regtest"] })).toEqual([]);
  });
  it("write the language's decimal separator into the example", () => {
    expect(amountErrorText("de", "ambiguous", ",")).toContain("1,5");
    expect(amountErrorText("en", "ambiguous", ".")).toContain("1.5");
    for (const l of LOCALES) expect(amountErrorText(l, "ambiguous", LOCALE_INFO[l].decimal)).not.toMatch(/\{/);
  });
});
