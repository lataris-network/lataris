// What the explorer says, in one language: `textsFor(locale)` gives the translator and the formatting helpers
// a sentence needs, so a sentence is composed in one place and a language's own word order, plurals, units
// and numerals come from its catalogue and `Intl`, never from English fragments. English is the default of
// every formatting function in the app (`textsFor("en")`), so a test or a call without a language reads as
// it always did.
import {
  createTranslator,
  formatCoinsL,
  formatCountL,
  formatDateL,
  formatNumberL,
  formatRelativeL,
  formatSI,
  type Locale,
  LOCALE_INFO,
  localeDir,
  NBSP,
  networkLabelL,
  type Translate,
} from "@ltr/ui-kit";
import { CATALOGUES } from "./index";

export interface Texts {
  locale: Locale;
  t: Translate<string>;
  /** `t` for a counted noun: `n("blocks", 3)` picks `blocks.one` / `.other` … and fills `{n}` with the grouped number. */
  n: (key: string, count: number) => string;
  /** A whole number with the design's gap between groups: `1 186`. */
  count: (n: number) => string;
  /** A number as `Intl` writes it in the language (percentages, ratios). */
  num: (n: number, options?: Intl.NumberFormatOptions) => string;
  /** An English-formatted decimal (`"1.5"`, `"1 234.01"`) with the language's decimal mark. */
  dec: (text: string) => string;
  coins: (units: number | bigint) => string;
  /** Coins with the ticker, which is never translated: `1,5 LTR`. */
  ltr: (units: number | bigint) => string;
  /** A date and minute in UTC, in the language. */
  date: (unix: number) => string;
  /** Relative under a day, then the date. */
  when: (unix: number, now?: number) => string;
  /** The network as a noun-less name: "Testnet", "Main". */
  network: (network: string) => string;
  /** Text kept left to right inside a right-to-left sentence (a hash, an address, a number with its unit). */
  iso: (text: string) => string;
  /** Short units: `45 s`, `3 min`, `5.2 h`, `3.1 d`. */
  unit: (kind: "s" | "min" | "h" | "d", value: string) => string;
  /** SI-prefixed quantity, three figures: `1.23 kB`, `18.6 MH/s`, with the language's decimal mark. */
  si: (value: number, unit: string, exact3?: boolean) => string;
  /** A text with `{name}` slots filled with nodes (links, times): `rich(t("key", {a: "{a}"}), {a: <b/>})`. */
  slots: (text: string) => string[];
}

const cache = new Map<Locale, Texts>();

export function textsFor(locale: Locale): Texts {
  const hit = cache.get(locale);
  if (hit) return hit;
  const t = createTranslator(CATALOGUES, locale) as Translate<string>;
  const mark = LOCALE_INFO[locale].decimal;
  const rtl = localeDir(locale) === "rtl";
  const count = (n: number) => formatCountL(locale, Math.round(n));
  const dec = (text: string) => (mark === "." ? text : text.replace(".", mark));
  const texts: Texts = {
    locale,
    t,
    n: (key, c) => t(key, { count: c, n: count(c) }),
    count,
    num: (n, options) => formatNumberL(locale, n, options),
    dec,
    coins: (units) => formatCoinsL(locale, units),
    ltr: (units) => `${formatCoinsL(locale, units)}${NBSP}LTR`,
    date: (unix) => formatDateL(locale, unix),
    when: (unix, now = Date.now() / 1000) => {
      const s = now - unix;
      return s < 86400 && s >= -60 ? formatRelativeL(locale, unix, now) : formatDateL(locale, unix);
    },
    network: (network) => networkLabelL(locale, network),
    iso: (text) => (rtl ? `⁦${text}⁩` : text),
    unit: (kind, value) => t(`unit.${kind}`, { n: value }),
    si: (value, unit, exact3 = false) => dec(formatSI(value, unit, { exact3 })),
    slots: (text) => text.split(/(\{\w+\})/),
  };
  cache.set(locale, texts);
  return texts;
}

/** The English texts: the default of every formatting function, so a call without a language reads as it always did. */
export const EN = textsFor("en");
