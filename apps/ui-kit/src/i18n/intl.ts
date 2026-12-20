// Numbers, dates and times in the reader's language, from `Intl`. Amounts are always written with Latin
// digits (the keypad, addresses and the services all use them) and keep the design's thin-space grouping
// of whole digits in every language: a gap reads the same everywhere, while a comma or a dot would read as a
// decimal point in half of them. Only the decimal point follows the language.

import { formatCoins as formatCoinsEn, GROUP_SEPARATOR, NBSP, TICKER } from "../format";
import { intlTag, LOCALE_INFO, type Locale } from "./locales";

const cache = new Map<string, Intl.NumberFormat | Intl.DateTimeFormat | Intl.RelativeTimeFormat | Intl.PluralRules>();
function memo<T extends object>(key: string, make: () => T): T {
  let v = cache.get(key) as T | undefined;
  if (!v) {
    v = make();
    cache.set(key, v as never);
  }
  return v;
}

/** Coins as text in the language: `formatCoinsL("de", 495000015711n)` → `"4 950,00015711"` (no-break gap). */
export function formatCoinsL(locale: Locale, units: number | bigint, minDecimals = 0): string {
  const plain = formatCoinsEn(units, minDecimals); // groups with GROUP_SEPARATOR, "." decimal point
  const mark = LOCALE_INFO[locale].decimal;
  return mark === "." ? plain : plain.replace(".", mark);
}

/** Coins with the ticker, which is never translated: `"1,5 LTR"`. */
export function formatAmountL(locale: Locale, units: number | bigint, minDecimals = 0): string {
  return `${formatCoinsL(locale, units, minDecimals)}${NBSP}${TICKER}`;
}

/** An integer or decimal number, grouped as `Intl` groups it in the language (counts, heights, percentages). */
export function formatNumberL(locale: Locale, n: number | bigint, options?: Intl.NumberFormatOptions): string {
  const key = `n:${locale}:${JSON.stringify(options ?? {})}`;
  return memo(key, () => new Intl.NumberFormat(intlTag(locale), options)).format(n);
}

/** A whole number grouped with the design's gap instead of the language's own mark: block heights, counts. */
export function formatCountL(locale: Locale, n: number | bigint): string {
  return formatNumberL(locale, n, { useGrouping: false }).replace(/\B(?=(\d{3})+(?!\d))/g, GROUP_SEPARATOR);
}

/** A time and unit, as the language writes it: `formatUnitL("de", 10, "minute")` → `"10 Min."`. */
export function formatUnitL(locale: Locale, value: number, unit: "second" | "minute" | "hour" | "day"): string {
  return formatNumberL(locale, value, { style: "unit", unit, unitDisplay: "short" });
}

const UTC_DATE = { timeZone: "UTC", year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZoneName: "short" } as const;

/**
 * A date and minute in UTC (the design shows UTC everywhere): `"7 Dec 2026, 16:42 UTC"` in English. The zone is
 * written `UTC` in every language: engines name it differently by their own data (`TU`, `GMT`, a word), and a page
 * drawn when the site is built must read the same as the one the browser draws.
 */
export function formatDateL(locale: Locale, unixSeconds: number): string {
  const f = memo(`d:${locale}`, () => new Intl.DateTimeFormat(`${locale}-u-ca-gregory-nu-latn`, UTC_DATE));
  const parts = f.formatToParts(new Date(unixSeconds * 1000));
  return parts
    .map((part) => (part.type === "timeZoneName" ? "UTC" : part.value))
    .join("")
    .replace(/ /g, " ");
}

/**
 * How long ago (or from now), in the language: "now", "42 sec. ago", "3 min. ago", "5 hr. ago",
 * "2 days ago". The units are `Intl`'s own, so plurals are right in every language.
 */
export function formatRelativeL(locale: Locale, unixSeconds: number, nowSeconds: number = Date.now() / 1000): string {
  const f = memo(`r:${locale}`, () => new Intl.RelativeTimeFormat(`${locale}-u-nu-latn`, { numeric: "auto", style: "short" }));
  const diff = Math.trunc(unixSeconds - nowSeconds); // negative: the past
  const a = Math.abs(diff);
  if (a < 5) return f.format(0, "second");
  if (a < 60) return f.format(diff, "second");
  if (a < 3600) return f.format(Math.trunc(diff / 60), "minute");
  if (a < 86400) return f.format(Math.trunc(diff / 3600), "hour");
  return f.format(Math.trunc(diff / 86400), "day");
}

/** A countdown `"14:05"` for 845 seconds, `"0:00"` once past; Latin digits in every language. */
export function formatCountdown(seconds: number): string {
  const left = Math.max(0, Math.floor(seconds));
  return `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
}

/** The plural category of `n` in the language: `"one"`, `"few"`, `"many"`, `"other"`, … */
export function pluralCategory(locale: Locale, n: number): Intl.LDMLPluralRule {
  return memo(`p:${locale}`, () => new Intl.PluralRules(locale)).select(n);
}

/** The plural categories a language needs (`ja`: other; `ru`: one, few, many, other; `ar`: all six). */
export function pluralCategories(locale: Locale): readonly Intl.LDMLPluralRule[] {
  return new Intl.PluralRules(locale).resolvedOptions().pluralCategories as Intl.LDMLPluralRule[];
}
