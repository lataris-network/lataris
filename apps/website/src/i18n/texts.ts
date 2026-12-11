// What the site says in one language: `textsFor(locale, catalogue)` gives the translator and the few
// formatting helpers a sentence needs, so a sentence is composed from its catalogue entry and `Intl`, never
// from English fragments. Plain functions: the pages' hook (use.tsx) and the static build both use them.
import { createTranslator, formatCoinsL, formatCountL, formatDate, formatDateL, formatNumber, formatNumberL, type Locale, type Translate } from "@ltr/ui-kit";
import { en, type SiteKey } from "./en";
import { dirOf, localePath } from "./paths";

export type Catalogue = Readonly<Record<string, string>>;

export interface Texts {
  locale: Locale;
  dir: "ltr" | "rtl";
  /** A catalogue text; `{name}` placeholders from `vars`, plurals from `vars.count`. */
  t: Translate<SiteKey>;
  /** A whole number as the language groups it: the design's gap between groups of three digits. */
  n: (value: number | bigint) => string;
  /** A decimal figure with a fixed number of decimals, the language's own mark: `6.1` is `6,1` in German. */
  dec: (value: number, digits: number) => string;
  /** Coins as the language writes them, without the ticker: `1,5`. */
  coins: (units: number | bigint, minDecimals?: number) => string;
  /** A date and minute in UTC. */
  date: (unixSeconds: number) => string;
  /** The address of a page of the site in this language (`/why` is `/es/why`), without the base path. */
  to: (path: string) => string;
}

const cache = new Map<Locale, { source: Catalogue; texts: Texts }>();

/** The texts of `locale`; `catalogue` is its catalogue (English needs none). English's own formatters are
 * the kit's, which the pages used before the site had languages, so English reads exactly as it did. */
export function textsFor(locale: Locale, catalogue: Catalogue = en): Texts {
  const hit = cache.get(locale);
  if (hit && hit.source === catalogue) return hit.texts;
  const t = createTranslator<SiteKey>({ en, [locale]: catalogue } as never, locale);
  const english = locale === "en";
  const texts: Texts = {
    locale,
    dir: dirOf(locale),
    t,
    n: (value) => (english ? formatNumber(value) : formatCountL(locale, value)),
    dec: (value, digits) => formatNumberL(locale, value, { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false }),
    coins: (units, minDecimals = 0) => formatCoinsL(locale, units, minDecimals),
    date: (unixSeconds) => (english ? formatDate(unixSeconds) : formatDateL(locale, unixSeconds)),
    to: (path) => localePath(locale, path),
  };
  cache.set(locale, { source: catalogue, texts });
  return texts;
}
