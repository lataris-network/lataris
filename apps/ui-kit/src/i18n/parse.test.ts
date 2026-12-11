import { describe, expect, it } from "vitest";
import { formatCoinsL } from "./intl";
import { LOCALE_INFO, LOCALES, type Locale } from "./locales";
import { parseAmount } from "./parse";

const ok = (text: string, locale: Locale) => {
  const r = parseAmount(text, locale);
  if (!r.ok) throw new Error(`${JSON.stringify(text)} in ${locale} refused: ${r.error}`);
  return r;
};
const refused = (text: string, locale: Locale) => {
  const r = parseAmount(text, locale);
  return r.ok ? `accepted ${r.canonical}` : r.error;
};
const COIN = 100_000_000n;

describe.each(LOCALES)("parseAmount in %s", (locale) => {
  const dec = LOCALE_INFO[locale].decimal;
  const other = dec === "," ? "." : ",";

  it("reads the language's own decimal separator exactly", () => {
    expect(ok(`1${dec}5`, locale).units).toBe(COIN + COIN / 2n);
    expect(ok(`0${dec}00000001`, locale).units).toBe(1n);
    expect(ok(`123${dec}4567`, locale).units).toBe(12345670000n);
    expect(ok("42", locale).units).toBe(42n * COIN);
    expect(ok(`${dec}5`, locale).units).toBe(COIN / 2n);
  });

  it("never reads the other separator with one or two digits as grouping", () => {
    expect(refused(`1${other}5`, locale)).toBe("ambiguous");
    expect(refused(`1${other}25`, locale)).toBe("ambiguous");
    expect(refused(`12${other}5`, locale)).toBe("ambiguous");
  });

  it("refuses a lone separator before exactly three digits, in either style", () => {
    for (const s of [",", "."]) {
      expect(refused(`1${s}500`, locale)).toBe("ambiguous");
      expect(refused(`12${s}345`, locale)).toBe("ambiguous");
    }
  });

  it("accepts a separator when the integer part cannot be a group or the fraction is not three digits", () => {
    expect(ok(`0${dec}001`, locale).units).toBe(100_000n);
    expect(ok(`1234${dec}567`, locale).units).toBe(123456700000n);
    expect(ok(`1${dec}5000`, locale).units).toBe(COIN + COIN / 2n);
  });

  it("reads a space group, a no-break space and a thin space as grouping", () => {
    expect(ok("1 234", locale).units).toBe(1234n * COIN);
    expect(ok("1 234 567", locale).units).toBe(1234567n * COIN);
    expect(ok(`1 234${dec}5`, locale).units).toBe(123450000000n);
    expect(ok(`12 345${dec}25`, locale).units).toBe(1234525000000n);
  });

  it("reads grouping and a decimal when both marks are used unambiguously", () => {
    expect(ok("1,234.56", locale).units).toBe(123456000000n);
    expect(ok("1.234,56", locale).units).toBe(123456000000n);
    expect(ok("1,234,567", locale).units).toBe(1234567n * COIN);
    expect(ok("1.234.567", locale).units).toBe(1234567n * COIN);
    expect(ok("1,234,567.89", locale).units).toBe(123456789000000n);
  });

  it("is what formatCoinsL writes", () => {
    for (const units of [1n, 150000000n, 123456789012n, 495000015711n, 100000000000000n]) {
      const text = formatCoinsL(locale, units);
      expect(ok(text, locale).units).toBe(units);
    }
  });

  it("refuses what is not an amount", () => {
    expect(refused("", locale)).toBe("empty");
    expect(refused("   ", locale)).toBe("empty");
    for (const bad of ["abc", "1e5", "0x10", "-1", "+1", "−1", "1..5", "1,,5", "1.2.3", "1,2,3", "1 2", "12 34", "1,23,456", `1${dec}`, "٫", "1 000 00", "1-5", "1/2", "1_000"]) {
      expect(refused(bad, locale), bad).not.toMatch(/^accepted/);
    }
  });

  it("refuses more than eight decimals and amounts over the limit", () => {
    expect(refused(`1${dec}123456789`, locale)).toBe("too_many_decimals");
    expect(refused("1000000000", locale)).toBe("too_large");
    expect(ok("999999999", locale).units).toBe(999999999n * COIN);
    expect(parseAmount("21", locale, { maxUnits: 20n * COIN })).toEqual({ ok: false, error: "too_large" });
  });

  it("reads other scripts' digits and separators", () => {
    expect(ok("١٢٣", locale).units).toBe(123n * COIN);
    expect(ok("۱۲۳", locale).units).toBe(123n * COIN);
    expect(ok("１２３", locale).units).toBe(123n * COIN);
    expect(ok(`١${dec}٥`, locale).units).toBe(COIN + COIN / 2n);
    expect(ok(`1${dec}5`.replace(dec, dec === "," ? "，" : "．"), locale).units).toBe(COIN + COIN / 2n);
    expect(ok("١٬٢٣٤٫٥", locale).units).toBe(123450000000n);
  });
});

describe("the decimal table agrees with the platform", () => {
  it.each(LOCALES)("%s", (locale) => {
    const parts = new Intl.NumberFormat(`${locale}-u-nu-latn`).formatToParts(1234.5);
    expect(parts.find((p) => p.type === "decimal")?.value).toBe(LOCALE_INFO[locale].decimal);
  });
});

describe("the canonical text", () => {
  it("is dot-decimal, ungrouped, without padding zeros", () => {
    expect(ok("1.234,50", "de").canonical).toBe("1234.5");
    expect(ok("1 234,5", "fr").canonical).toBe("1234.5");
    expect(ok("007", "en").canonical).toBe("7");
    expect(ok("0,10", "es").canonical).toBe("0.1");
  });
});
