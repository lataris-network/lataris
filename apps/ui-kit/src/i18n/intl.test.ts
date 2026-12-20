import { describe, expect, it } from "vitest";
import { formatAmountL, formatCoinsL, formatCountL, formatCountdown, formatDateL, formatNumberL, formatRelativeL, formatUnitL, pluralCategories, pluralCategory } from "./intl";
import { LOCALES } from "./locales";

const NB = " ";

describe("amounts keep the design's gap and take the language's decimal point", () => {
  it("English", () => expect(formatCoinsL("en", 495000015711n)).toBe(`4${NB}950.00015711`));
  it("German, French, Russian, Albanian: a comma", () => {
    for (const l of ["de", "fr", "ru", "sq", "es", "pt-BR", "it", "tr"] as const) expect(formatCoinsL(l, 495000015711n), l).toBe(`4${NB}950,00015711`);
  });
  it("Arabic, Chinese, Japanese, Korean: a point, Latin digits", () => {
    for (const l of ["ar", "zh-CN", "ja", "ko"] as const) expect(formatCoinsL(l, 150000000n), l).toBe("1.5");
  });
  it("the ticker is written as it is, after a no-break space", () => {
    for (const l of LOCALES) expect(formatAmountL(l, 150000000n)).toMatch(/^1[.,]5 LTR$/);
  });
  it("pads decimals", () => expect(formatCoinsL("de", 5000000000n, 2)).toBe("50,00"));
});

describe("Intl formatting", () => {
  it("groups counts with the design's gap", () => {
    expect(formatCountL("en", 1234567)).toBe(`1${NB}234${NB}567`);
    expect(formatCountL("ar", 1234)).toBe(`1${NB}234`);
    expect(formatCountL("de", 12)).toBe("12");
  });
  it("formats numbers in the language, Latin digits", () => {
    expect(formatNumberL("de", 1234.5)).toBe("1.234,5");
    expect(formatNumberL("ar", 12.5)).toBe("12.5");
    expect(formatNumberL("en", 0.5, { style: "percent" })).toBe("50%");
  });
  it("writes a date in UTC", () => {
    const t = Date.UTC(2026, 11, 7, 16, 42) / 1000;
    expect(formatDateL("en", t)).toMatch(/Dec.*7|7.*Dec/);
    expect(formatDateL("en", t)).toContain("16:42");
    expect(formatDateL("en", t)).toContain("UTC");
    // The zone is written UTC in every language, whatever the engine's own name for it.
    for (const l of ["fr", "ar", "de", "ja", "ru", "sq"] as const) expect(formatDateL(l, t)).toContain("UTC");
    expect(formatDateL("fr", t)).not.toContain("TU");
    expect(formatDateL("de", t)).toContain("16:42");
    expect(formatDateL("ja", t)).toContain("2026");
    for (const l of LOCALES) expect(formatDateL(l, t), l).toMatch(/16:42/);
    expect(formatDateL("ar", t)).toMatch(/2026/);
  });
  it("writes relative times from Intl", () => {
    const now = 1_000_000;
    expect(formatRelativeL("en", now - 2, now)).toBe("now");
    expect(formatRelativeL("en", now - 42, now)).toMatch(/42 sec/);
    expect(formatRelativeL("en", now - 180, now)).toMatch(/3 min/);
    expect(formatRelativeL("en", now - 7200, now)).toMatch(/2 hr/);
    expect(formatRelativeL("de", now - 3 * 86400, now)).toMatch(/3/);
    for (const l of LOCALES) expect(formatRelativeL(l, now - 300, now), l).toMatch(/5/);
  });
  it("writes units", () => {
    expect(formatUnitL("en", 10, "minute")).toBe("10 min");
    expect(formatUnitL("de", 10, "minute")).toMatch(/^10\s?Min/);
  });
  it("counts down", () => {
    expect(formatCountdown(845)).toBe("14:05");
    expect(formatCountdown(-3)).toBe("0:00");
  });
  it("selects plural categories", () => {
    expect(pluralCategory("en", 1)).toBe("one");
    expect(pluralCategory("en", 2)).toBe("other");
    expect(pluralCategory("ru", 3)).toBe("few");
    expect(pluralCategory("ru", 5)).toBe("many");
    expect(pluralCategory("ja", 1)).toBe("other");
    expect(pluralCategory("ar", 2)).toBe("two");
    expect(pluralCategories("ar")).toEqual(["zero", "one", "two", "few", "many", "other"]);
  });
});
