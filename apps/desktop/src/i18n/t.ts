// The translation helper: t("key") is the text of `key` in the current language (the kit's translator,
// apps/ui-kit/src/i18n/t.ts: {placeholders} and plurals `key.one` / `key.other` chosen from `count`).
// The current language is held here for the code that is not a component (model.ts); the screen sets it
// from the language menu (`<Localized>` in main.tsx) before it renders, so every text on a screen is in
// one language. Text computed once at load would stay in the language it loaded with: model.ts makes its
// lists when they are asked for.
import {
  type BaseKey,
  createTranslator,
  DEFAULT_LOCALE,
  formatCountL,
  formatNumberL,
  formatRelativeL,
  intlTag,
  isLocale,
  type Locale,
  type Translate,
  type Vars,
} from "@ltr/ui-kit";
import { CATALOGUES, type MessageKey } from "./index";

export type { MessageKey };
/** What `t` takes: a key, or the base of a plural's `.one` / `.other` keys. */
export type TextKey = BaseKey<MessageKey>;

let current: Locale = DEFAULT_LOCALE;
let translate: Translate<string> = createTranslator(CATALOGUES, current) as Translate<string>;

/** Use the language `code` (English if it is none of the thirteen). */
export function setLanguage(code: string): void {
  const next: Locale = isLocale(code) ? code : DEFAULT_LOCALE;
  if (next === current) return;
  current = next;
  translate = createTranslator(CATALOGUES, current) as Translate<string>;
}

/** The language in use. */
export function language(): Locale {
  return current;
}

/** The text of `key`, with each {name} replaced by `vars[name]`. */
export function t(key: TextKey, vars?: Vars): string {
  return translate(key, vars);
}

/** A whole number as the language writes it (grouped as `Intl` groups it). */
export function num(n: number): string {
  return formatCountL(current, n);
}

/** A number with the digits after the decimal mark the language writes, at most `max`. */
export function decimal(n: number, max: number): string {
  return formatNumberL(current, n, { minimumFractionDigits: max, maximumFractionDigits: max });
}

/** An amount of time in one unit, spelled out: "9 minutes", "2 Stunden". */
export function span(n: number, unit: "minute" | "hour" | "day"): string {
  return formatNumberL(current, n, { style: "unit", unit, unitDisplay: "long" });
}

/** A range of one unit, in the language's own way: "4–9 minutes". */
export function spanRange(low: number, high: number, unit: "minute" | "hour" | "day"): string {
  const f = new Intl.NumberFormat(intlTag(current), { style: "unit", unit, unitDisplay: "long" });
  const range = (f as unknown as { formatRange?: (a: number, b: number) => string }).formatRange;
  return range ? range.call(f, low, high) : t("duration.range", { low: f.format(low), high: f.format(high) });
}

/** How long ago, in the language ("3 days ago"). */
export function ago(unixSeconds: number, nowSeconds: number): string {
  return formatRelativeL(current, unixSeconds, nowSeconds);
}

/** Sentences joined as the language writes them (no space between sentences in Chinese and Japanese). */
export function sentences(...parts: (string | null | false | undefined)[]): string {
  const joiner = current === "zh-CN" || current === "ja" ? "" : " ";
  return parts.filter((p): p is string => typeof p === "string" && p !== "").join(joiner);
}
